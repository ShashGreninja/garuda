//! winsol-bridge entry point. See `lib.rs` and docs/extension/PROTOCOL.md.
//!
//! Threads: the main thread reads Chrome's frames from stdin; one thread per socket accepts
//! clients; one thread per connected client reads its lines. Writes to stdout and to each
//! client go through mutexes, so frames and lines never interleave.
//!
//! Logs go to stderr (Chrome's log) and carry codes only, never message contents.

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufReader, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};
use winsol_bridge::framing::{read_frame, read_line_limited, write_frame, Line};
use winsol_bridge::policy::{
    check_message, envelope, parse_from_extension, valid_id, Channel, Dir, FromExtension,
    MAX_FROM_EXTENSION, MAX_TO_EXTENSION, VERSION,
};
use winsol_bridge::token;

const HELLO_MAX: usize = 4096;
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

struct Slot {
    conn: u64,
    stream: UnixStream,
}

struct Shared {
    out: Mutex<io::Stdout>,
    slots: Mutex<HashMap<Channel, Slot>>,
    tokens: HashMap<Channel, String>,
    next: AtomicU64,
    sockets: Vec<PathBuf>,
}

impl Shared {
    fn next_id(&self) -> String {
        format!("b-{}", self.next.fetch_add(1, Ordering::Relaxed))
    }

    /// Sends one frame to the extension. If Chrome has gone away there is nothing left to do.
    fn send_ext(&self, v: &Value) {
        let body = match serde_json::to_vec(v) {
            Ok(b) => b,
            Err(_) => return,
        };
        if body.len() > MAX_TO_EXTENSION {
            eprintln!("winsol-bridge: dropped a message over Chrome's 1 MiB limit");
            return;
        }
        let mut out = self.out.lock().unwrap_or_else(|p| p.into_inner());
        if write_frame(&mut *out, &body).is_err() {
            self.cleanup();
            std::process::exit(0);
        }
    }

    fn status(&self, re: Option<&str>) {
        let slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        let state = |c: Channel| {
            if slots.contains_key(&c) {
                "connected"
            } else {
                "disconnected"
            }
        };
        let mut msg = json!({
            "type": "bridge.status",
            "id": self.next_id(),
            "pipeline": state(Channel::Pipeline),
            "engine": state(Channel::Engine),
            "version": env!("CARGO_PKG_VERSION"),
        });
        drop(slots);
        if let Some(re) = re {
            msg["re"] = Value::from(re);
        }
        self.send_ext(&envelope("bridge", msg));
    }

    fn bridge_error(&self, code: &str, ch: Option<Channel>, re: Option<&str>) {
        let mut msg = json!({ "type": "bridge.error", "id": self.next_id(), "code": code });
        if let Some(c) = ch {
            msg["ch"] = Value::from(c.name());
        }
        if let Some(re) = re {
            msg["re"] = Value::from(re);
        }
        self.send_ext(&envelope("bridge", msg));
    }

    /// Writes one line to the client on `ch`. Drops the client if the write fails.
    fn send_client(&self, ch: Channel, msg: &Value) -> Result<(), &'static str> {
        let mut line = serde_json::to_vec(msg).map_err(|_| "invalid_message")?;
        line.push(b'\n');
        let mut slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        let slot = slots.get_mut(&ch).ok_or("not_connected")?;
        if slot
            .stream
            .write_all(&line)
            .and_then(|_| slot.stream.flush())
            .is_err()
        {
            slots.remove(&ch);
            drop(slots);
            self.status(None);
            return Err("not_connected");
        }
        Ok(())
    }

    fn cleanup(&self) {
        for p in &self.sockets {
            let _ = fs::remove_file(p);
        }
    }
}

fn winsol_home() -> io::Result<PathBuf> {
    let home = match std::env::var_os("WINSOL_HOME") {
        Some(h) if !h.is_empty() => PathBuf::from(h),
        _ => {
            let h = std::env::var_os("HOME")
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
            PathBuf::from(h).join(".winsol")
        }
    };
    if !home.exists() {
        fs::create_dir_all(&home)?;
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
    }
    let mode = fs::metadata(&home)?.permissions().mode();
    if mode & 0o007 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "WINSOL_HOME is accessible by other users; chmod it to 0700 (or 0750 for a shared group)",
        ));
    }
    Ok(home)
}

fn bind(path: &Path) -> io::Result<UnixListener> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_socket() {
            fs::remove_file(path)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a non-socket file is in the way",
            ));
        }
    }
    let listener = UnixListener::bind(path)?;
    let mode = if std::env::var("WINSOL_SOCKET_GROUP").as_deref() == Ok("1") {
        0o660
    } else {
        0o600
    };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(listener)
}

/// Checks the first line from a client. Returns the hello's id on success.
fn check_hello(
    ch: Channel,
    line: &[u8],
    expected: &str,
) -> Result<String, (&'static str, Option<String>)> {
    let v: Value = serde_json::from_slice(line).map_err(|_| ("bad_hello", None))?;
    let obj = v.as_object().ok_or(("bad_hello", None))?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| valid_id(s))
        .map(String::from);
    if obj.get("type").and_then(Value::as_str) != Some("hello") || id.is_none() || obj.len() != 5 {
        return Err(("bad_hello", id));
    }
    if obj.get("v").and_then(Value::as_u64) != Some(VERSION) {
        return Err(("bad_version", id));
    }
    if obj.get("role").and_then(Value::as_str) != Some(ch.name()) {
        return Err(("bad_role", id));
    }
    match obj.get("token").and_then(Value::as_str) {
        Some(t) if token::equal(t, expected) => Ok(id.unwrap_or_default()),
        _ => Err(("bad_token", id)),
    }
}

fn write_line(stream: &mut UnixStream, v: &Value) {
    if let Ok(mut b) = serde_json::to_vec(v) {
        b.push(b'\n');
        let _ = stream.write_all(&b);
        let _ = stream.flush();
    }
}

fn handle_client(shared: Arc<Shared>, ch: Channel, mut stream: UnixStream) {
    let conn = shared.next.fetch_add(1, Ordering::Relaxed);
    let reader_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(reader_stream);
    let _ = stream.set_read_timeout(Some(HELLO_TIMEOUT));

    let hello = match read_line_limited(&mut reader, HELLO_MAX) {
        Ok(Line::Data(l)) => l,
        _ => {
            write_line(
                &mut stream,
                &json!({"type": "hello.err", "id": shared.next_id(), "code": "bad_hello"}),
            );
            return;
        }
    };
    let hello_id = match check_hello(ch, &hello, &shared.tokens[&ch]) {
        Ok(id) => id,
        Err((code, re)) => {
            eprintln!("winsol-bridge: {} client refused: {code}", ch.name());
            let mut m = json!({"type": "hello.err", "id": shared.next_id(), "code": code});
            if let Some(re) = re {
                m["re"] = Value::from(re);
            }
            write_line(&mut stream, &m);
            return;
        }
    };

    {
        let mut slots = shared.slots.lock().unwrap_or_else(|p| p.into_inner());
        if slots.contains_key(&ch) {
            drop(slots);
            write_line(
                &mut stream,
                &json!({"type": "hello.err", "id": shared.next_id(), "re": hello_id, "code": "busy"}),
            );
            return;
        }
        let writer = match stream.try_clone() {
            Ok(s) => s,
            Err(_) => return,
        };
        // Written while holding the lock, so nothing can reach the client before hello.ok.
        write_line(
            &mut stream,
            &json!({"type": "hello.ok", "id": shared.next_id(), "re": hello_id, "v": VERSION}),
        );
        slots.insert(
            ch,
            Slot {
                conn,
                stream: writer,
            },
        );
    }
    let _ = stream.set_read_timeout(None);
    shared.status(None);

    loop {
        match read_line_limited(&mut reader, ch.max_from_client()) {
            Ok(Line::Data(l)) => {
                if l.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                let checked = serde_json::from_slice::<Value>(&l)
                    .map_err(|_| "invalid_json")
                    .and_then(|v| check_message(ch, Dir::FromClient, &v).map(|_| v));
                match checked {
                    Ok(v) => shared.send_ext(&envelope(ch.name(), v)),
                    Err(code) => {
                        eprintln!("winsol-bridge: {} message refused: {code}", ch.name());
                        let _ = shared.send_client(
                            ch,
                            &json!({"type": "error", "id": shared.next_id(), "code": code}),
                        );
                    }
                }
            }
            Ok(Line::TooLong) => {
                eprintln!("winsol-bridge: {} message refused: too_large", ch.name());
                let _ = shared.send_client(
                    ch,
                    &json!({"type": "error", "id": shared.next_id(), "code": "too_large"}),
                );
            }
            Ok(Line::Eof) | Err(_) => break,
        }
    }

    let mut slots = shared.slots.lock().unwrap_or_else(|p| p.into_inner());
    if slots.get(&ch).map(|s| s.conn) == Some(conn) {
        slots.remove(&ch);
        drop(slots);
        shared.status(None);
    }
}

fn main() {
    // Chrome passes the caller's origin (and on Windows a window handle) as arguments; the
    // host manifest's allowed_origins already restricts who can start us, so they're unused.
    let home = match winsol_home() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("winsol-bridge: {e}");
            std::process::exit(1);
        }
    };
    let mut tokens = HashMap::new();
    for ch in Channel::ALL {
        match token::load_or_create(&home.join(format!("{}.token", ch.name()))) {
            Ok(t) => {
                tokens.insert(ch, t);
            }
            Err(e) => {
                eprintln!("winsol-bridge: {} token: {e}", ch.name());
                std::process::exit(1);
            }
        }
    }
    let sockets: Vec<PathBuf> = Channel::ALL
        .iter()
        .map(|c| home.join(format!("{}.sock", c.name())))
        .collect();
    let shared = Arc::new(Shared {
        out: Mutex::new(io::stdout()),
        slots: Mutex::new(HashMap::new()),
        tokens,
        next: AtomicU64::new(1),
        sockets: sockets.clone(),
    });

    for (ch, path) in Channel::ALL.into_iter().zip(sockets.iter()) {
        let listener = match bind(path) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("winsol-bridge: cannot listen on {}: {e}", path.display());
                shared.cleanup();
                std::process::exit(1);
            }
        };
        let shared = Arc::clone(&shared);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = Arc::clone(&shared);
                thread::spawn(move || handle_client(shared, ch, stream));
            }
        });
    }

    shared.status(None);

    let stdin = io::stdin();
    let mut input = stdin.lock();
    loop {
        match read_frame(&mut input, MAX_FROM_EXTENSION) {
            Ok(Some(body)) => match parse_from_extension(&body) {
                Ok(FromExtension::StatusGet { id }) => shared.status(Some(&id)),
                Ok(FromExtension::Forward { ch, msg }) => {
                    if let Err(code) = shared.send_client(ch, &msg) {
                        let re = msg.get("id").and_then(Value::as_str).map(String::from);
                        shared.bridge_error(code, Some(ch), re.as_deref());
                    }
                }
                Err((code, ch, re)) => shared.bridge_error(code, ch, re.as_deref()),
            },
            Ok(None) => break,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                shared.bridge_error("too_large", None, None)
            }
            Err(_) => break,
        }
    }
    shared.cleanup();
}
