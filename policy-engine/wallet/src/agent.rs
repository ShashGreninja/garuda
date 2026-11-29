//! The agent socket (docs/AGENT-INBOX.md, pipeline D71): the wallet's second input, on only with
//! `--agent`. An external agent (Claude Code, Codex, Antigravity) connected to `pipeline.mcp`
//! sends one `plan` per connection: the script it wrote and the user's own words. The wallet
//! hands both to its pipeline child as an `agent` message, then everything runs as for a typed
//! message (the check, `act()`, the engine's card), and the outcome goes back on the same
//! connection as one `result`.
//!
//! The socket lives in a directory only this user can open (0700), is itself 0600, and a
//! connection from any other uid is closed unanswered.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

const MAX_LINE: u64 = 1 << 20;
const MAX_SCRIPT: usize = 8000;
const MAX_TEXT: usize = 4000;

/// One plan from an agent, with its open connection for the answer.
pub(crate) struct Plan {
    pub(crate) script: String,
    pub(crate) user_text: String,
    pub(crate) conn: UnixStream,
}

/// The plan being run: the pipeline message's id, its connection, and whether the pipeline
/// has replied (then the engine's answers decide the outcome).
pub(crate) struct Job {
    pub(crate) id: String,
    pub(crate) conn: UnixStream,
    pub(crate) replied: bool,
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
pub(crate) fn listen(path: &Path, deliver: impl Fn(Plan) + Send + 'static) -> Result<Guard> {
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
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { continue };
            if peer_uid(&conn) != Some(uid()) {
                continue; // dropped: another user's process gets nothing
            }
            match read_plan(&mut conn) {
                Ok((script, user_text)) => deliver(Plan {
                    script,
                    user_text,
                    conn,
                }),
                Err(why) => answer(&mut conn, "error", &[], &why),
            }
        }
    });
    Ok(Guard(path.to_path_buf()))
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

#[cfg(target_os = "linux")]
fn peer_uid(conn: &UnixStream) -> Option<u32> {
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
    (rc == 0).then_some(cred.uid)
}

#[cfg(not(target_os = "linux"))]
fn peer_uid(conn: &UnixStream) -> Option<u32> {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: a valid socket fd and two out-parameters.
    let rc = unsafe { libc::getpeereid(conn.as_raw_fd(), &mut uid, &mut gid) };
    (rc == 0).then_some(uid)
}

/// The one `plan` line, read strictly: exactly `type`, `version` (1), `script`, `user_text`.
fn read_plan(conn: &mut UnixStream) -> Result<(String, String), String> {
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

pub(crate) fn parse_plan(line: &[u8]) -> Result<(String, String), String> {
    let v: Value = serde_json::from_slice(line).map_err(|_| "the plan isn't JSON".to_string())?;
    let o = v.as_object().ok_or("the plan isn't an object")?;
    let mut keys: Vec<&str> = o.keys().map(String::as_str).collect();
    keys.sort_unstable();
    if keys != ["script", "type", "user_text", "version"] || o["type"] != "plan" {
        return Err("a plan has exactly type, version, script and user_text".into());
    }
    if o["version"] != 1 {
        return Err("this wallet speaks version 1".into());
    }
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
    Ok((script.to_string(), text.to_string()))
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
    let codes: Vec<&str> = results.iter().filter_map(|r| r["code"].as_str()).collect();
    if !codes.is_empty() && codes.iter().all(|c| *c == "ok") {
        "sent"
    } else if codes
        .iter()
        .any(|c| matches!(*c, "declined" | "cancelled" | "canceled"))
    {
        "cancelled"
    } else {
        "denied"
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
            json!({"intent": word(r["intent"].as_str().unwrap_or("")),
                   "code": word(r["code"].as_str().unwrap_or(""))})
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

    fn rand_tag() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 1_000_000
    }

    #[test]
    fn a_plan_has_exactly_its_fields() {
        let ok = br#"{"type":"plan","version":1,"script":"pay(payees=[\"alice\"], amounts=[\"0.01\"])","user_text":"send 0.01 to alice"}"#;
        assert!(parse_plan(ok).is_ok());
        for bad in [
            &br#"{"type":"plan","version":1,"script":"x","user_text":"y","extra":1}"#[..],
            br#"{"type":"plan","version":2,"script":"x","user_text":"y"}"#,
            br#"{"type":"plan","version":1,"script":"","user_text":"y"}"#,
            br#"{"type":"plan","version":1,"script":"x"}"#,
            br#"{"type":"turn","version":1,"script":"x","user_text":"y"}"#,
            b"not json",
        ] {
            assert!(parse_plan(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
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
            r#"{{"type":"plan","version":1,"script":"status()","user_text":"status"}}"#
        )
        .unwrap();
        let mut plan = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(plan.user_text, "status");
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
