//! Runs the real winsol-bridge binary: Chrome's side over stdin/stdout, clients over the sockets.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use winsol_bridge::framing::{read_frame, write_frame};

struct Bridge {
    child: Child,
    stdin: Option<ChildStdin>,
    frames: Receiver<Value>,
    home: PathBuf,
}

impl Bridge {
    fn start() -> Bridge {
        let home = std::env::temp_dir().join(format!(
            "winsol-it-{}-{}",
            std::process::id(),
            rand_suffix()
        ));
        fs::create_dir_all(&home).unwrap();
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_winsol-bridge"))
            .env("WINSOL_HOME", &home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        thread::spawn(move || {
            while let Ok(Some(f)) = read_frame(&mut stdout, 2 * 1024 * 1024) {
                if tx
                    .send(serde_json::from_slice::<Value>(&f).unwrap())
                    .is_err()
                {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        let b = Bridge {
            child,
            stdin,
            frames: rx,
            home,
        };
        let first = b.next_frame();
        assert_eq!(first["msg"]["type"], "bridge.status");
        assert_eq!(first["msg"]["pipeline"], "disconnected");
        b
    }

    fn next_frame(&self) -> Value {
        self.frames
            .recv_timeout(Duration::from_secs(5))
            .expect("expected a frame from the bridge")
    }

    fn no_frame(&self) {
        assert!(
            self.frames
                .recv_timeout(Duration::from_millis(300))
                .is_err(),
            "expected no frame"
        );
    }

    fn send(&mut self, v: Value) {
        write_frame(
            self.stdin.as_mut().unwrap(),
            &serde_json::to_vec(&v).unwrap(),
        )
        .unwrap();
    }

    fn token(&self, role: &str) -> String {
        fs::read_to_string(self.home.join(format!("{role}.token")))
            .unwrap()
            .trim()
            .to_string()
    }

    fn sock(&self, role: &str) -> PathBuf {
        self.home.join(format!("{role}.sock"))
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.home);
    }
}

fn rand_suffix() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

struct Client {
    w: UnixStream,
    r: BufReader<UnixStream>,
}

impl Client {
    fn connect(path: &Path) -> Client {
        let deadline = Instant::now() + Duration::from_secs(5);
        let s = loop {
            match UnixStream::connect(path) {
                Ok(s) => break s,
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                Err(e) => panic!("connect: {e}"),
            }
        };
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        Client {
            r: BufReader::new(s.try_clone().unwrap()),
            w: s,
        }
    }

    fn send(&mut self, v: Value) {
        let mut b = serde_json::to_vec(&v).unwrap();
        b.push(b'\n');
        self.w.write_all(&b).unwrap();
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        self.r.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or(Value::Null)
    }

    fn hello(&mut self, role: &str, token: &str) -> Value {
        self.send(json!({"type": "hello", "id": "h1", "v": 1, "role": role, "token": token}));
        self.recv()
    }
}

#[test]
fn routes_messages_and_enforces_the_rules() {
    let mut b = Bridge::start();

    // Permissions on the socket and the token.
    let mode = fs::metadata(b.sock("pipeline"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);

    // A wrong token is refused and nothing connects.
    let mut bad = Client::connect(&b.sock("pipeline"));
    let r = bad.hello("pipeline", &"0".repeat(64));
    assert_eq!(r["type"], "hello.err");
    assert_eq!(r["code"], "bad_token");
    b.no_frame();

    // The wrong role on a socket is refused.
    let mut wrong = Client::connect(&b.sock("engine"));
    let r = wrong.hello("pipeline", &b.token("pipeline"));
    assert_eq!(r["code"], "bad_role");

    // A good pipeline client connects; the extension hears about it.
    let mut p = Client::connect(&b.sock("pipeline"));
    let r = p.hello("pipeline", &b.token("pipeline"));
    assert_eq!(r["type"], "hello.ok");
    assert_eq!(r["re"], "h1");
    let st = b.next_frame();
    assert_eq!(st["msg"]["pipeline"], "connected");
    assert_eq!(st["msg"]["engine"], "disconnected");

    // A second client on the same socket is busy.
    let mut second = Client::connect(&b.sock("pipeline"));
    assert_eq!(
        second.hello("pipeline", &b.token("pipeline"))["code"],
        "busy"
    );

    // Pipeline → extension, tagged with the socket's channel.
    p.send(json!({"type": "chat.reply", "id": "p1", "conversation": "c1", "text": "hi"}));
    let f = b.next_frame();
    assert_eq!(f["v"], 1);
    assert_eq!(f["ch"], "pipeline");
    assert_eq!(f["msg"]["text"], "hi");

    // The pipeline can't deliver an engine message to the extension.
    p.send(json!({"type": "approval.request", "id": "p2", "request": "r1"}));
    assert_eq!(p.recv()["code"], "type_not_allowed");
    b.no_frame();

    // Junk is refused too.
    p.send(json!(["not", "an", "object"]));
    assert_eq!(p.recv()["code"], "invalid_message");

    // Extension → pipeline: forwarded without the envelope.
    b.send(json!({"v": 1, "ch": "pipeline", "msg": {"type": "chat.send", "id": "e1", "conversation": "c1", "text": "pay"}}));
    let got = p.recv();
    assert_eq!(got["type"], "chat.send");
    assert!(got.get("ch").is_none());

    // The extension may not send pipeline-bound messages the pipeline would send.
    b.send(json!({"v": 1, "ch": "pipeline", "msg": {"type": "chat.reply", "id": "e2"}}));
    let err = b.next_frame();
    assert_eq!(err["msg"]["type"], "bridge.error");
    assert_eq!(err["msg"]["code"], "type_not_allowed");

    // Engine not connected.
    b.send(json!({"v": 1, "ch": "engine", "msg": {"type": "review", "id": "e3", "request": "r1"}}));
    let err = b.next_frame();
    assert_eq!(err["msg"]["code"], "not_connected");
    assert_eq!(err["msg"]["re"], "e3");

    // Status on request.
    b.send(json!({"v": 1, "ch": "bridge", "msg": {"type": "bridge.status.get", "id": "s1"}}));
    let st = b.next_frame();
    assert_eq!(st["msg"]["re"], "s1");

    // Disconnecting the client is reported.
    drop(p);
    let st = b.next_frame();
    assert_eq!(st["msg"]["pipeline"], "disconnected");

    // Closing stdin (Chrome closed the port) stops the bridge and removes the sockets.
    b.stdin = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while b.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "bridge did not exit");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!b.sock("pipeline").exists());
    assert!(!b.sock("engine").exists());
}

#[test]
fn refuses_a_home_other_users_can_read() {
    let home = std::env::temp_dir().join(format!("winsol-it-open-{}", rand_suffix()));
    fs::create_dir_all(&home).unwrap();
    fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_winsol-bridge"))
        .env("WINSOL_HOME", &home)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    fs::remove_dir_all(&home).unwrap();
}
