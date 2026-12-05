//! The agent socket (reference/AGENT-INBOX.md, pipeline D75): the wallet's second input, on only with
//! `--agent`. An external agent (Claude Code, Codex, Antigravity) connected to `pipeline.mcp`
//! sends one `plan` per connection: the script it wrote and the user's own words. The wallet
//! hands both to its pipeline child as an `agent` message, then everything runs as for a typed
//! message (the check, `act()`, the engine's card), and the outcome goes back on the same
//! connection as one `result`.
//!
//! The socket lives in a directory only this user can open (0700), is itself 0600, and a
//! connection from any other uid is closed unanswered.
//!
//! Every plan carries the MCP server's identity: the name its agent gave and a random key made
//! when that process started (policy engine D180). A key the wallet hasn't seen this session is
//! asked about once, in the wallet, with the connecting process shown (`Agents`); only an agent
//! the user allowed gets its plans run. Nothing about agents is saved: closing the wallet forgets
//! them all.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

const MAX_LINE: u64 = 1 << 20;
const MAX_SCRIPT: usize = 8000;
const MAX_TEXT: usize = 4000;
/// Refusals within `QUIET_WINDOW` after which new agents aren't asked about for that long.
const QUIET_AFTER: usize = 3;
const QUIET_WINDOW: Duration = Duration::from_secs(10 * 60);
/// Plans one allowed agent may send within `RATE_WINDOW`; more are turned away unasked, so an
/// agent that was talked into it can't flood the user with approval questions (D222).
const RATE_PLANS: usize = 10;
const RATE_WINDOW: Duration = Duration::from_secs(10 * 60);
/// Connections read at once; more are closed unanswered, so a few silent clients can't stall
/// the socket (D181).
const MAX_READERS: usize = 8;
/// Entries `/agent log` keeps.
const LOG_KEEP: usize = 100;

/// Who sent a plan: the name its agent gave (`[a-z0-9._-]{1,32}`, the agent's own word), the
/// MCP server's key (64 hex characters), and the connecting process's id where the OS says.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Identity {
    pub(crate) name: String,
    pub(crate) key: String,
    pub(crate) pid: Option<i32>,
}

impl Identity {
    /// Eight hex characters to tell keys apart on screen. Not the key: a hash of it (FNV-1a),
    /// so the screen never shows any part of the secret.
    pub(crate) fn fingerprint(&self) -> String {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in self.key.bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        format!("{:08x}", h >> 32)
    }
}

/// One plan from an agent, with its open connection for the answer.
pub(crate) struct Plan {
    pub(crate) script: String,
    pub(crate) user_text: String,
    pub(crate) agent: Identity,
    pub(crate) conn: UnixStream,
}

/// An agent the user allowed this session.
struct Paired {
    name: String,
    key: String,
    since: Instant,
    plans: u32,
    /// When its plans of the last `RATE_WINDOW` ran.
    recent: Vec<Instant>,
}

/// What to do with a plan from this identity.
#[derive(Debug, PartialEq)]
pub(crate) enum Verdict {
    Allowed,
    /// `/agent off`: every plan is refused until `/agent on`.
    Paused,
    /// The user said no to this key this session.
    Refused,
    /// Too many refusals lately: new agents aren't asked about for a while.
    Quiet,
    /// An allowed agent sent `RATE_PLANS` plans within `RATE_WINDOW`: wait (D222).
    Limited,
    /// A key not seen this session: ask the user.
    Ask,
}

/// The agents of this wallet session: allowed, refused, and whether agents are paused. Kept in
/// memory only (D180).
#[derive(Default)]
pub(crate) struct Agents {
    paired: Vec<Paired>,
    refused: Vec<String>,
    refusals: Vec<Instant>,
    quiet_until: Option<Instant>,
    pub(crate) paused: bool,
    log: Vec<Entry>,
}

impl Agents {
    pub(crate) fn verdict(&self, id: &Identity, now: Instant) -> Verdict {
        if self.paused {
            Verdict::Paused
        } else if self.refused.iter().any(|k| same(k, &id.key)) {
            Verdict::Refused
        } else if let Some(p) = self.paired.iter().find(|p| same(&p.key, &id.key)) {
            let recent = p
                .recent
                .iter()
                .filter(|t| now.duration_since(**t) < RATE_WINDOW)
                .count();
            if recent >= RATE_PLANS {
                Verdict::Limited
            } else {
                Verdict::Allowed
            }
        } else if self.quiet_until.is_some_and(|t| now < t) {
            Verdict::Quiet
        } else {
            Verdict::Ask
        }
    }

    pub(crate) fn allow(&mut self, id: &Identity, now: Instant) {
        if !self.paired.iter().any(|p| same(&p.key, &id.key)) {
            self.paired.push(Paired {
                name: id.name.clone(),
                key: id.key.clone(),
                since: now,
                plans: 0,
                recent: Vec::new(),
            });
        }
    }

    /// The user said no to this key. True when this refusal starts a quiet period.
    pub(crate) fn refuse(&mut self, id: &Identity, now: Instant) -> bool {
        self.refused.push(id.key.clone());
        self.refusals
            .retain(|t| now.duration_since(*t) < QUIET_WINDOW);
        self.refusals.push(now);
        if self.refusals.len() >= QUIET_AFTER {
            self.refusals.clear();
            self.quiet_until = Some(now + QUIET_WINDOW);
            return true;
        }
        false
    }

    /// One more plan run for this agent.
    pub(crate) fn ran(&mut self, id: &Identity, now: Instant) {
        if let Some(p) = self.paired.iter_mut().find(|p| same(&p.key, &id.key)) {
            p.plans += 1;
            p.recent.retain(|t| now.duration_since(*t) < RATE_WINDOW);
            p.recent.push(now);
        }
    }

    /// Forgets the agents `what` names: `all`, a name or a fingerprint. Their next plan asks again.
    /// Returns the names forgotten.
    pub(crate) fn revoke(&mut self, what: &str) -> Vec<String> {
        let what = what.trim().to_lowercase();
        let hit = |p: &Paired| {
            what == "all"
                || p.name == what
                || Identity {
                    name: String::new(),
                    key: p.key.clone(),
                    pid: None,
                }
                .fingerprint()
                    == what
        };
        let (gone, kept): (Vec<Paired>, Vec<Paired>) =
            std::mem::take(&mut self.paired).into_iter().partition(hit);
        self.paired = kept;
        gone.into_iter().map(|p| p.name).collect()
    }

    /// One line per allowed agent, for `/agent`.
    pub(crate) fn lines(&self, now: Instant) -> Vec<String> {
        self.paired
            .iter()
            .map(|p| {
                let key = Identity {
                    name: String::new(),
                    key: p.key.clone(),
                    pid: None,
                }
                .fingerprint();
                let mins = now.duration_since(p.since).as_secs() / 60;
                format!(
                    "{} · key {key} · allowed {mins} min ago · {} request{}",
                    p.name,
                    p.plans,
                    if p.plans == 1 { "" } else { "s" }
                )
            })
            .collect()
    }

    pub(crate) fn refused_count(&self) -> usize {
        self.refused.len()
    }

    /// Notes how a plan from `id` ended (`/agent log`). The words are cut to one short line.
    pub(crate) fn record(&mut self, id: &Identity, words: &str, outcome: &str, now: Instant) {
        let words: String = words.split_whitespace().collect::<Vec<_>>().join(" ");
        let short: String = words.chars().take(60).collect();
        self.log.push(Entry {
            at: now,
            name: id.name.clone(),
            key: id.fingerprint(),
            words: if short.len() < words.len() {
                format!("{short}…")
            } else {
                short
            },
            outcome: outcome.to_string(),
        });
        if self.log.len() > LOG_KEEP {
            self.log.remove(0);
        }
    }

    /// `/agent log`: newest first.
    pub(crate) fn log_lines(&self, now: Instant) -> Vec<String> {
        self.log
            .iter()
            .rev()
            .map(|e| {
                let mins = now.duration_since(e.at).as_secs() / 60;
                format!(
                    "{mins} min ago · {} · {} · {} · \"{}\"",
                    e.name, e.key, e.outcome, e.words
                )
            })
            .collect()
    }
}

/// Equal keys, compared without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// The connecting process for the pairing question: its name, id and parent's name, from
/// `/proc` on Linux and libproc on macOS (D195). When it is gone, as much as is known.
pub(crate) fn peer_process(pid: Option<i32>) -> String {
    let Some(pid) = pid.filter(|p| *p > 0) else {
        return "unknown (this OS doesn't say)".into();
    };
    let comm = |p: i32| {
        proc_comm(p).map(|s| {
            s.trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(32)
                .collect::<String>()
        })
    };
    let Some(name) = comm(pid) else {
        return format!("pid {pid}");
    };
    let parent = proc_parent(pid).and_then(comm);
    match parent {
        Some(parent) => format!("{name} (pid {pid}), started by {parent}"),
        None => format!("{name} (pid {pid})"),
    }
}

#[cfg(target_os = "linux")]
fn proc_comm(p: i32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{p}/comm")).ok()
}

/// /proc/<pid>/stat: "pid (comm) state ppid ..."; comm may hold spaces, so split after ')'.
#[cfg(target_os = "linux")]
fn proc_parent(p: i32) -> Option<i32> {
    let s = std::fs::read_to_string(format!("/proc/{p}/stat")).ok()?;
    let (_, rest) = s.rsplit_once(')')?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(target_os = "macos")]
fn proc_comm(p: i32) -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: proc_name writes at most `buf.len()` bytes and returns how many.
    let n = unsafe { libc::proc_name(p, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

#[cfg(target_os = "macos")]
fn proc_parent(p: i32) -> Option<i32> {
    // SAFETY: proc_bsdinfo is a plain C struct; proc_pidinfo fills at most `size` bytes of it.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    let n =
        unsafe { libc::proc_pidinfo(p, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    (n == size).then_some(info.pbi_ppid as i32)
}

/// Whether the agent is still waiting on this connection: false once it has closed it (an agent
/// that gave up must not have its plan run later).
pub(crate) fn still_there(conn: &UnixStream) -> bool {
    let mut b = [0u8; 1];
    // SAFETY: a valid socket fd and a one-byte buffer; MSG_PEEK leaves the data in place.
    let n = unsafe {
        libc::recv(
            conn.as_raw_fd(),
            b.as_mut_ptr().cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    n != 0
}

/// The plan being run: the pipeline message's id, its connection, and whether the pipeline
/// has replied (then the engine's answers decide the outcome).
pub(crate) struct Job {
    pub(crate) id: String,
    pub(crate) conn: UnixStream,
    pub(crate) replied: bool,
    /// Who sent it and their words, for `/agent log`.
    pub(crate) agent: Identity,
    pub(crate) words: String,
}

/// One line of `/agent log`: every plan an agent sent this session and how it ended.
struct Entry {
    at: Instant,
    name: String,
    key: String,
    words: String,
    outcome: String,
}

/// Removes the socket when the wallet exits.
pub(crate) struct Guard(PathBuf);

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn uid() -> u32 {
    // SAFETY: getuid has no preconditions and can't fail.
    unsafe { libc::getuid() }
}

/// `--agent-socket`, else `$PIPELINE_AGENT_SOCKET`, else `$XDG_RUNTIME_DIR/ef-wallet/agent.sock`,
/// else `<tempdir>/ef-wallet-<uid>/agent.sock` (the rule `pipeline/mcp/inbox.py` uses).
pub(crate) fn socket_path(arg: Option<PathBuf>) -> PathBuf {
    if let Some(p) = arg {
        return p;
    }
    if let Some(p) = std::env::var_os("PIPELINE_AGENT_SOCKET").filter(|p| !p.is_empty()) {
        return p.into();
    }
    if let Some(base) = std::env::var_os("XDG_RUNTIME_DIR").filter(|p| !p.is_empty()) {
        return PathBuf::from(base).join("ef-wallet").join("agent.sock");
    }
    std::env::temp_dir()
        .join(format!("ef-wallet-{}", uid()))
        .join("agent.sock")
}

/// Binds the socket and starts accepting. Every well-formed plan goes to `deliver`; a bad one
/// gets an `error` result here and never reaches the wallet.
pub(crate) fn listen(path: &Path, deliver: impl Fn(Plan) + Send + Sync + 'static) -> Result<Guard> {
    let dir = path
        .parent()
        .context("the agent socket path has no directory")?;
    private_dir(dir)?;
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_socket() && m.uid() == uid() => {
            if UnixStream::connect(path).is_ok() {
                bail!(
                    "another wallet is already listening for agents at {}",
                    path.display()
                );
            }
            std::fs::remove_file(path).context("removing a stale agent socket")?;
        }
        Ok(_) => bail!("{} exists and isn't this user's socket", path.display()),
        Err(_) => {}
    }
    let listener = UnixListener::bind(path)
        .with_context(|| format!("listening for agents at {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    let deliver = Arc::new(deliver);
    let readers = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else { continue };
            let Some((peer, pid)) = peer_cred(&conn) else {
                continue;
            };
            if peer != uid() {
                continue; // dropped: another user's process gets nothing
            }
            // Each connection is read on its own thread (it may take up to 10 s), at most
            // MAX_READERS at once; beyond that the connection is closed unanswered (D181).
            if readers.fetch_add(1, Ordering::SeqCst) >= MAX_READERS {
                readers.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let (deliver, readers) = (Arc::clone(&deliver), Arc::clone(&readers));
            std::thread::spawn(move || {
                read_one(conn, pid, &*deliver);
                readers.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    Ok(Guard(path.to_path_buf()))
}

/// Reads one connection's plan and hands it on, or answers `error` for a bad one.
fn read_one<F: Fn(Plan)>(mut conn: UnixStream, pid: Option<i32>, deliver: &F) {
    match read_plan(&mut conn) {
        Ok((script, user_text, mut agent)) => {
            agent.pid = pid;
            deliver(Plan {
                script,
                user_text,
                agent,
                conn,
            })
        }
        Err(why) => answer(&mut conn, "error", &[], &why),
    }
}

fn private_dir(dir: &Path) -> Result<()> {
    if std::fs::symlink_metadata(dir).is_err() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
    }
    let m = std::fs::symlink_metadata(dir)?;
    if !m.is_dir() || m.uid() != uid() || m.mode() & 0o077 != 0 {
        bail!(
            "{} must be a directory of this user's with mode 0700; the agent socket wasn't started",
            dir.display()
        );
    }
    Ok(())
}

/// The peer's uid, and its pid where the OS says (Linux).
#[cfg(target_os = "linux")]
fn peer_cred(conn: &UnixStream) -> Option<(u32, Option<i32>)> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: a valid socket fd and a buffer of the size passed.
    let rc = unsafe {
        libc::getsockopt(
            conn.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    (rc == 0).then_some((cred.uid, Some(cred.pid)))
}

/// macOS: the uid from getpeereid, the pid from LOCAL_PEERPID (D195).
#[cfg(not(target_os = "linux"))]
fn peer_cred(conn: &UnixStream) -> Option<(u32, Option<i32>)> {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: a valid socket fd and two out-parameters.
    let rc = unsafe { libc::getpeereid(conn.as_raw_fd(), &mut uid, &mut gid) };
    if rc != 0 {
        return None;
    }
    #[cfg(target_os = "macos")]
    let pid = {
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        // SAFETY: getsockopt writes at most `len` bytes into `pid`. SOL_LOCAL is 0.
        let rc = unsafe {
            libc::getsockopt(
                conn.as_raw_fd(),
                0,
                libc::LOCAL_PEERPID,
                (&raw mut pid).cast(),
                &mut len,
            )
        };
        (rc == 0 && pid > 0).then_some(pid)
    };
    #[cfg(not(target_os = "macos"))]
    let pid = None;
    Some((uid, pid))
}

/// The one `plan` line, read strictly: exactly `type`, `version` (2), `script`, `user_text`,
/// `agent`.
fn read_plan(conn: &mut UnixStream) -> Result<(String, String, Identity), String> {
    conn.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut line = Vec::new();
    BufReader::new(conn.try_clone().map_err(|e| e.to_string())?)
        .take(MAX_LINE + 1)
        .read_until(b'\n', &mut line)
        .map_err(|_| "the plan didn't arrive".to_string())?;
    if line.len() as u64 > MAX_LINE {
        return Err("the plan is over 1 MiB".into());
    }
    parse_plan(&line)
}

pub(crate) fn parse_plan(line: &[u8]) -> Result<(String, String, Identity), String> {
    let v: Value = serde_json::from_slice(line).map_err(|_| "the plan isn't JSON".to_string())?;
    let o = v.as_object().ok_or("the plan isn't an object")?;
    let mut keys: Vec<&str> = o.keys().map(String::as_str).collect();
    keys.sort_unstable();
    if keys != ["agent", "script", "type", "user_text", "version"] || o["type"] != "plan" {
        return Err("a plan has exactly type, version, script, user_text and agent".into());
    }
    if o["version"] != 2 {
        return Err("this wallet speaks version 2".into());
    }
    let agent = parse_identity(&o["agent"])?;
    let (Some(script), Some(text)) = (o["script"].as_str(), o["user_text"].as_str()) else {
        return Err("script and user_text are strings".into());
    };
    if script.trim().is_empty() || script.chars().count() > MAX_SCRIPT {
        return Err(format!(
            "the script is empty or over {MAX_SCRIPT} characters"
        ));
    }
    if text.trim().is_empty() || text.chars().count() > MAX_TEXT {
        return Err(format!("user_text is empty or over {MAX_TEXT} characters"));
    }
    // Terminal escapes and other control characters could draw fake lines in the chat; hidden
    // characters in the script could make it read differently from how it shows under /debug.
    // (Hidden characters in user_text are the prompt guard's, which also counts a strike.)
    if has_control(script) || text.chars().any(|c| c.is_control() && c != '\n') {
        return Err("the plan holds control characters".into());
    }
    if crate::guard::check(script) == Some("holds hidden characters") {
        return Err("the script holds hidden characters".into());
    }
    Ok((script.to_string(), text.to_string(), agent))
}

/// `agent`: exactly `name` (`[a-z0-9._-]{1,32}`) and `key` (64 lowercase hex characters).
fn parse_identity(v: &Value) -> Result<Identity, String> {
    let bad = || "agent has exactly name ([a-z0-9._-], 1-32) and key (64 hex)".to_string();
    let o = v.as_object().ok_or_else(bad)?;
    let mut keys: Vec<&str> = o.keys().map(String::as_str).collect();
    keys.sort_unstable();
    let (Some(name), Some(key)) = (
        o.get("name").and_then(Value::as_str),
        o.get("key").and_then(Value::as_str),
    ) else {
        return Err(bad());
    };
    let name_ok = (1..=32).contains(&name.len())
        && name.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        });
    let key_ok = key.len() == 64
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if keys != ["key", "name"] || !name_ok || !key_ok {
        return Err(bad());
    }
    Ok(Identity {
        name: name.to_string(),
        key: key.to_string(),
        pid: None,
    })
}

fn has_control(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
}

/// Reads answer without a card, so their codes would tell the agent about the user's data
/// (a payee that isn't saved, reads switched off): the agent hears `done` for every read.
const READS: &[&str] = &["status", "history", "activity", "rate", "insight"];

/// What the agent hears for a pipeline error: the code and a fixed sentence, never the
/// pipeline's own message, which can quote names, amounts or what a document said.
pub(crate) fn error_message(code: &str) -> String {
    let code = if code.starts_with("E_")
        && code.len() <= 40
        && code[2..]
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        code
    } else {
        "E_UNKNOWN"
    };
    let text = match code {
        "E_CANCELLED" => "the user said no",
        "E_UNGROUNDED" => "a name, amount or address in the script isn't in the user's words",
        "E_PLAN_REJECTED" => "the wallet refused this plan",
        "E_SCRIPT_REJECTED" => "the script isn't in the allowed language",
        "E_SENSITIVE_INPUT" => "the plan holds something that looks like a key or password",
        "E_FLOW_BLOCKED" => "the script used a value it may not use there",
        "E_PAYLOAD_INVALID" => "the script made a request the wallet can't send",
        "E_SAME_WALLET" => "a wallet can't pay itself",
        "E_TOO_LONG" => "the user's words are too long",
        _ => "the wallet's pipeline couldn't run this plan",
    };
    format!("{code}: {text}")
}

/// The one `result` line; the connection closes after it.
pub(crate) fn answer(conn: &mut UnixStream, outcome: &str, results: &[Value], message: &str) {
    let mut msg = json!({"type": "result", "outcome": outcome, "results": results});
    if !message.is_empty() {
        msg["message"] = json!(message.chars().take(300).collect::<String>());
    }
    let _ = writeln!(conn, "{msg}");
    let _ = conn.flush();
    let _ = conn.shutdown(std::net::Shutdown::Both);
}

/// The outcome of an answered plan from the engine's codes, `[{intent, code}]`.
pub(crate) fn outcome(results: &[Value]) -> &'static str {
    let read = |r: &&Value| r["intent"].as_str().is_some_and(|i| READS.contains(&i));
    if !results.is_empty() && results.iter().all(|r| read(&r)) {
        return "sent"; // reads only: answered in the wallet, whatever the engine said
    }
    let codes: Vec<&str> = results
        .iter()
        .filter(|r| !read(r))
        .filter_map(|r| r["code"].as_str())
        .collect();
    let sent = codes.iter().filter(|c| **c == "ok").count();
    if codes.is_empty() {
        "error" // nothing the engine answered: the plan ended before any request ran
    } else if sent == codes.len() {
        "sent"
    } else if sent > 0 {
        "partial" // some went through: the agent must not simply retry them all (D181)
    } else if codes
        .iter()
        .any(|c| matches!(*c, "declined" | "cancelled" | "canceled"))
    {
        "cancelled"
    } else if codes.iter().all(|c| FAILURES.contains(c)) {
        "error" // nothing decided against it: the engine or the chain failed (D223)
    } else {
        "denied"
    }
}

/// Engine codes for a request that stopped before anything was sent and before anyone said no.
/// They are `error`, which the MCP server treats as safe to retry; the user's and the policy's
/// refusals stay `denied`. Codes that can follow a partial send (`not_sent`, `unknown_outcome`,
/// `disconnected`, `expired`, `engine_error`) stay out (D223).
const FAILURES: &[&str] = &[
    "preflight_failed",
    "keystore_mismatch",
    "signing_failed",
    "bad_rpc",
    "indexer_unavailable",
    "busy",
    "bad_request",
    "bad_message",
    "bad_version",
];

/// The message that goes with a `partial` outcome: how many requests went through.
pub(crate) fn summary(results: &[Value]) -> String {
    let actions: Vec<&Value> = results
        .iter()
        .filter(|r| !r["intent"].as_str().is_some_and(|i| READS.contains(&i)))
        .collect();
    let sent = actions.iter().filter(|r| r["code"] == "ok").count();
    if sent > 0 && sent < actions.len() {
        format!(
            "{sent} of {} requests went through; the others didn't (see results)",
            actions.len()
        )
    } else {
        String::new()
    }
}

/// The engine's codes cut to the result's alphabet (`[a-z0-9_]{1,40}`), at most 32.
pub(crate) fn clean(results: &[Value]) -> Vec<Value> {
    let word = |s: &str| {
        let w: String = s
            .chars()
            .map(|c| c.to_ascii_lowercase())
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(40)
            .collect();
        if w.is_empty() { "unknown".into() } else { w }
    };
    results
        .iter()
        .take(32)
        .map(|r| {
            let intent = word(r["intent"].as_str().unwrap_or(""));
            let code = if READS.contains(&intent.as_str()) {
                "done".to_string()
            } else {
                word(r["code"].as_str().unwrap_or(""))
            };
            json!({"intent": intent, "code": code})
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn short_dir() -> PathBuf {
        // AF_UNIX paths are short (104 bytes on macOS): a fresh folder under /tmp.
        let d = PathBuf::from(format!("/tmp/efa{}-{}", std::process::id(), rand_tag()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// Unique within this test process. A clock stamp was not: on macOS it ticks in
    /// microseconds, so parallel tests got the same folder and removed each other's sockets.
    fn rand_tag() -> u64 {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    const KEY: &str = "abababababababababababababababababababababababababababababababab";

    fn id(name: &str, key: &str) -> Identity {
        Identity {
            name: name.into(),
            key: key.into(),
            pid: None,
        }
    }

    fn line(v: Value) -> Vec<u8> {
        v.to_string().into_bytes()
    }

    #[test]
    fn a_plan_has_exactly_its_fields() {
        let agent = json!({"name": "claude-code", "key": KEY});
        let ok = line(
            json!({"type": "plan", "version": 2, "script": "pay(payees=[\"alice\"], amounts=[\"0.01\"])",
                             "user_text": "send 0.01 to alice", "agent": agent}),
        );
        let (_, _, who) = parse_plan(&ok).unwrap();
        assert_eq!(who, id("claude-code", KEY));
        for bad in [
            json!({"type": "plan", "version": 2, "script": "x", "user_text": "y", "agent": agent, "extra": 1}),
            json!({"type": "plan", "version": 1, "script": "x", "user_text": "y", "agent": agent}),
            json!({"type": "plan", "version": 1, "script": "x", "user_text": "y"}),
            json!({"type": "plan", "version": 2, "script": "", "user_text": "y", "agent": agent}),
            json!({"type": "plan", "version": 2, "script": "x", "agent": agent}),
            json!({"type": "turn", "version": 2, "script": "x", "user_text": "y", "agent": agent}),
            json!({"type": "plan", "version": 2, "script": "x", "user_text": "y"}),
            json!({"type": "plan", "version": 2, "script": "x", "user_text": "y", "agent": {"name": "a"}}),
            json!({"type": "plan", "version": 2, "script": "x", "user_text": "y",
                   "agent": {"name": "Claude Code", "key": KEY}}),
            json!({"type": "plan", "version": 2, "script": "x", "user_text": "y",
                   "agent": {"name": "a", "key": "AB".repeat(32)}}),
            json!({"type": "plan", "version": 2, "script": "x", "user_text": "y",
                   "agent": {"name": "a", "key": "ab"}}),
            json!({"type": "plan", "version": 2, "script": "x", "user_text": "y",
                   "agent": {"name": "a", "key": KEY, "pid": 1}}),
        ] {
            assert!(parse_plan(&line(bad.clone())).is_err(), "{bad}");
        }
        assert!(parse_plan(b"not json").is_err());
    }

    #[test]
    fn agents_are_asked_about_once_and_can_be_revoked() {
        let now = Instant::now();
        let mut a = Agents::default();
        let claude = id("claude-code", KEY);
        assert_eq!(a.verdict(&claude, now), Verdict::Ask);
        a.allow(&claude, now);
        assert_eq!(a.verdict(&claude, now), Verdict::Allowed);
        // The same name with another key is another agent.
        assert_eq!(
            a.verdict(&id("claude-code", &"cd".repeat(32)), now),
            Verdict::Ask
        );
        a.ran(&claude, now);
        assert!(
            a.lines(now)[0].starts_with("claude-code · key ")
                && a.lines(now)[0].ends_with("1 request")
        );
        a.paused = true;
        assert_eq!(a.verdict(&claude, now), Verdict::Paused);
        a.paused = false;
        assert_eq!(
            a.revoke(&claude.fingerprint()),
            vec!["claude-code".to_string()]
        );
        assert_eq!(a.verdict(&claude, now), Verdict::Ask);
        a.allow(&claude, now);
        assert!(a.revoke("nobody").is_empty());
        assert_eq!(a.revoke("all").len(), 1);
        assert!(a.lines(now).is_empty());
    }

    // regression: D222
    #[test]
    fn an_allowed_agent_cant_flood_the_user_with_plans() {
        let now = Instant::now();
        let mut a = Agents::default();
        let claude = id("claude-code", KEY);
        a.allow(&claude, now);
        for _ in 0..RATE_PLANS {
            assert_eq!(a.verdict(&claude, now), Verdict::Allowed);
            a.ran(&claude, now);
        }
        assert_eq!(a.verdict(&claude, now), Verdict::Limited);
        // Another allowed agent has its own budget.
        let other = id("cursor", &"cd".repeat(32));
        a.allow(&other, now);
        assert_eq!(a.verdict(&other, now), Verdict::Allowed);
        // The window slides: ten minutes on, the agent may ask again.
        assert_eq!(a.verdict(&claude, now + RATE_WINDOW), Verdict::Allowed);
    }

    #[test]
    fn refusals_stick_and_three_quiet_new_agents() {
        let now = Instant::now();
        let mut a = Agents::default();
        let keys = ["01", "02", "03", "04"].map(|k| k.repeat(32));
        assert!(!a.refuse(&id("x", &keys[0]), now));
        assert_eq!(a.verdict(&id("x", &keys[0]), now), Verdict::Refused);
        assert!(!a.refuse(&id("x", &keys[1]), now));
        assert!(
            a.refuse(&id("x", &keys[2]), now),
            "the third refusal quiets new agents"
        );
        assert_eq!(a.verdict(&id("y", &keys[3]), now), Verdict::Quiet);
        assert_eq!(
            a.verdict(&id("y", &keys[3]), now + QUIET_WINDOW),
            Verdict::Ask
        );
        assert_eq!(a.refused_count(), 3);
    }

    #[test]
    fn a_partial_success_is_told_apart() {
        let r = [
            json!({"intent": "pay", "code": "ok"}),
            json!({"intent": "pay", "code": "over_cap"}),
        ];
        assert_eq!(outcome(&r), "partial");
        assert!(summary(&r).starts_with("1 of 2 requests went through"));
        assert_eq!(
            outcome(&[json!({"intent": "pay", "code": "wrong_password"})]),
            "denied"
        );
        assert_eq!(
            outcome(&[json!({"intent": "pay", "code": "declined"})]),
            "cancelled"
        );
        assert_eq!(
            outcome(&[json!({"intent": "pay"})]),
            "error",
            "no engine code at all"
        );
        assert_eq!(summary(&[json!({"intent": "pay", "code": "ok"})]), "");
        // Reads don't count towards partial.
        let reads = [
            json!({"intent": "status", "code": "refused"}),
            json!({"intent": "pay", "code": "ok"}),
        ];
        assert_eq!(outcome(&reads), "sent");
        assert_eq!(summary(&reads), "");
    }

    #[test]
    fn the_log_keeps_every_plan_newest_first() {
        let now = Instant::now();
        let mut a = Agents::default();
        let who = id("claude-code", KEY);
        a.record(&who, "send 0.01 eth\nto alice", "sent", now);
        a.record(&who, &"x".repeat(100), "busy", now);
        let lines = a.log_lines(now);
        assert!(lines[0].contains("busy") && lines[0].contains(&format!("{}…", "x".repeat(60))));
        assert!(lines[1].contains("sent") && lines[1].contains("\"send 0.01 eth to alice\""));
        assert!(
            !lines.iter().any(|l| l.contains(KEY)),
            "the log shows the fingerprint, never the key"
        );
        for _ in 0..LOG_KEEP {
            a.record(&who, "again", "sent", now);
        }
        assert_eq!(a.log_lines(now).len(), LOG_KEEP);
    }

    #[test]
    fn a_silent_client_doesnt_stall_the_socket() {
        let dir = short_dir();
        let path = dir.join("a.sock");
        let (tx, rx) = std::sync::mpsc::channel();
        let guard = listen(&path, move |p| {
            let _ = tx.send(p);
        })
        .unwrap();
        let good = format!(
            r#"{{"type":"plan","version":2,"script":"status()","user_text":"status","agent":{{"name":"a","key":"{KEY}"}}}}"#
        );
        // One client connects and says nothing; another's plan still arrives at once.
        let _silent = UnixStream::connect(&path).unwrap();
        let mut c = UnixStream::connect(&path).unwrap();
        writeln!(c, "{good}").unwrap();
        let p = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("stalled behind a silent client");
        assert_eq!(p.user_text, "status");
        drop(p);
        drop(_silent);
        // With MAX_READERS silent clients open, one more is closed unanswered.
        std::thread::sleep(Duration::from_millis(200));
        let silent: Vec<UnixStream> = (0..MAX_READERS)
            .map(|_| UnixStream::connect(&path).unwrap())
            .collect();
        std::thread::sleep(Duration::from_millis(300));
        let mut extra = UnixStream::connect(&path).unwrap();
        let _ = writeln!(extra, "{good}");
        extra
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut got = String::new();
        let _ = BufReader::new(&extra).read_line(&mut got);
        assert!(got.is_empty(), "closed without an answer: {got}");
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        // Once they go, the socket takes plans again.
        drop(silent);
        std::thread::sleep(Duration::from_millis(300));
        let mut c = UnixStream::connect(&path).unwrap();
        writeln!(c, "{good}").unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(3)).is_ok());
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_fingerprint_shows_no_part_of_the_key() {
        let f = id("a", KEY).fingerprint();
        assert_eq!(f.len(), 8);
        assert!(!KEY.contains(&f));
        assert_ne!(f, id("a", &"cd".repeat(32)).fingerprint());
    }

    #[test]
    fn the_peer_process_is_named() {
        let me = peer_process(Some(std::process::id() as i32));
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            assert!(
                me.contains(&format!("pid {}", std::process::id())) && me.contains("started by"),
                "{me}"
            );
        }
        assert!(peer_process(None).starts_with("unknown"));
    }

    #[test]
    fn a_closed_connection_is_noticed() {
        let (a, b) = UnixStream::pair().unwrap();
        assert!(still_there(&a));
        drop(b);
        assert!(!still_there(&a));
    }

    #[test]
    fn outcomes_follow_the_engine_codes() {
        assert_eq!(outcome(&[json!({"intent": "pay", "code": "ok"})]), "sent");
        assert_eq!(
            outcome(&[json!({"intent": "pay", "code": "declined"})]),
            "cancelled"
        );
        assert_eq!(
            outcome(&[json!({"intent": "pay", "code": "over_cap"})]),
            "denied"
        );
        let c = clean(&[json!({"intent": "Pay", "code": "over-cap!"})]);
        assert_eq!(c[0], json!({"intent": "pay", "code": "overcap"}));
    }

    // regression: policy-engine D223
    #[test]
    fn a_failed_preflight_is_an_error_not_a_denial() {
        assert_eq!(
            outcome(&[json!({"intent": "pay", "code": "preflight_failed"})]),
            "error"
        );
        assert_eq!(
            outcome(&[json!({"intent": "pay", "code": "bad_rpc"})]),
            "error"
        );
        assert_eq!(
            outcome(&[
                json!({"intent": "pay", "code": "preflight_failed"}),
                json!({"intent": "pay", "code": "policy_denied"}),
            ]),
            "denied",
            "a real no wins over a fault"
        );
    }

    #[test]
    fn control_and_hidden_characters_are_refused() {
        let plan = |script: &str, text: &str| {
            parse_plan(&line(
                json!({"type": "plan", "version": 2, "script": script, "user_text": text,
                                    "agent": {"name": "a", "key": KEY}}),
            ))
        };
        assert!(plan("status()\n", "show\nmy status").is_ok());
        assert!(
            plan("status()", "pay alice\u{1b}[2J 0.01").is_err(),
            "a terminal escape"
        );
        assert!(plan("status()", "pay alice\r 0.01").is_err());
        assert!(plan("status()\u{7}", "status").is_err());
        assert!(
            plan(
                "pay(payees=[\"al\u{200b}ice\"], amounts=[\"1\"])",
                "pay alice 1"
            )
            .is_err()
        );
        // Hidden characters in the user's words are left to the prompt guard (a strike).
        assert!(plan("status()", "sta\u{202e}tus").is_ok());
    }

    #[test]
    fn reads_tell_the_agent_nothing() {
        let c = clean(&[
            json!({"intent": "status", "code": "refused"}),
            json!({"intent": "history", "code": "ok"}),
            json!({"intent": "pay", "code": "ok"}),
        ]);
        assert_eq!(c[0]["code"], "done");
        assert_eq!(c[1]["code"], "done");
        assert_eq!(c[2]["code"], "ok");
        let refused = [json!({"intent": "status", "code": "refused"})];
        let answered = [json!({"intent": "status", "code": "ok"})];
        assert_eq!(outcome(&refused), outcome(&answered));
        assert_eq!(
            outcome(&[
                json!({"intent": "status", "code": "refused"}),
                json!({"intent": "pay", "code": "ok"})
            ]),
            "sent"
        );
    }

    #[test]
    fn errors_reach_the_agent_as_fixed_text() {
        assert_eq!(
            error_message("E_CANCELLED"),
            "E_CANCELLED: the user said no"
        );
        assert_eq!(
            error_message("E_UNGROUNDED"),
            "E_UNGROUNDED: a name, amount or address in the script isn't in the user's words"
        );
        assert!(error_message("E_SOMETHING_NEW").starts_with("E_SOMETHING_NEW: "));
        assert!(error_message("rm -rf /").starts_with("E_UNKNOWN: "));
        assert!(error_message("E_bad").starts_with("E_UNKNOWN: "));
    }

    #[test]
    fn the_socket_is_private_and_answers_bad_plans() {
        let dir = short_dir();
        let path = dir.join("a.sock");
        let (tx, rx) = std::sync::mpsc::channel();
        let guard = listen(&path, move |p| {
            let _ = tx.send(p);
        })
        .unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let mut bad = UnixStream::connect(&path).unwrap();
        writeln!(bad, r#"{{"type":"plan"}}"#).unwrap();
        let mut got = String::new();
        BufReader::new(bad).read_line(&mut got).unwrap();
        assert!(got.contains(r#""outcome":"error""#), "{got}");

        let mut good = UnixStream::connect(&path).unwrap();
        writeln!(
            good,
            r#"{{"type":"plan","version":2,"script":"status()","user_text":"status","agent":{{"name":"a","key":"{KEY}"}}}}"#
        )
        .unwrap();
        let mut plan = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(plan.user_text, "status");
        assert_eq!(plan.agent.name, "a");
        assert_eq!(
            plan.agent.pid,
            cfg!(any(target_os = "linux", target_os = "macos"))
                .then_some(std::process::id() as i32),
            "the connecting process (this test) is known on Linux and macOS"
        );
        answer(&mut plan.conn, "busy", &[], "");
        let mut got = String::new();
        BufReader::new(good).read_line(&mut got).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&got).unwrap(),
            json!({"type": "result", "outcome": "busy", "results": []})
        );

        assert!(
            listen(&path, |_| {}).is_err(),
            "a second wallet can't take the socket"
        );
        drop(guard);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_open_directory_is_refused() {
        let dir = short_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(listen(&dir.join("a.sock"), |_| {}).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
