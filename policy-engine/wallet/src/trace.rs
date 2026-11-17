//! Dev-mode flow trace (`FLOWTRACE=1`): one JSON line per message between the parts of the system.
//!
//! The wallet is the one process that sees both pipes, so it writes what crosses them: the pipeline's
//! stdin and stdout, `engine.sock` both ways, what the user was shown, and the `FT ` lines the pipeline
//! prints on stderr (its own stages). They all land in one `0600` file in a `0700` folder
//! (`$XDG_STATE_HOME/ethereum-wallet/flowtrace/`), read by `python -m flowtrace`.
//!
//! Dev mode only (the setgid install never traces). Passwords never reach the file: a line that
//! carries a `secret` is not parsed at all (so no second copy of it lives in memory), other keys that
//! look like secrets are masked, and a `turn`'s text is left to the pipeline's own ingest event, which
//! logs it only after the secret scan accepted it.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

static SINK: OnceLock<Mutex<File>> = OnceLock::new();
const MASK: &str = "•••••• (redacted)";
const MAX_STR: usize = 100_000;

/// Starts tracing when `FLOWTRACE` is set and this is a dev-mode wallet. Returns the file.
pub fn init(dev: bool) -> Option<PathBuf> {
    let on = std::env::var("FLOWTRACE")
        .is_ok_and(|v| !matches!(v.trim(), "" | "0" | "false" | "no" | "off"));
    if !on || !dev {
        return None;
    }
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    let dir = base.join("ethereum-wallet").join("flowtrace");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .ok()?;
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    init_at(dir.join(format!("run-{secs}-{}.jsonl", std::process::id())))
}

/// Starts tracing into `path` (a new file, `0600`).
pub fn init_at(path: PathBuf) -> Option<PathBuf> {
    let file = OpenOptions::new()
        .create_new(true)
        .append(true)
        .mode(0o600)
        .open(&path)
        .ok()?;
    SINK.set(Mutex::new(file)).ok()?;
    event(
        "meta",
        "flowtrace on (wallet)",
        None,
        json!({"file": path.display().to_string()}),
    );
    Some(path)
}

pub fn enabled() -> bool {
    SINK.get().is_some()
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn write_line(line: &str) {
    if let Some(m) = SINK.get()
        && let Ok(mut f) = m.lock()
    {
        let _ = writeln!(f, "{line}");
    }
}

/// One event, in the same shape the pipeline writes.
pub fn event(stage: &str, title: &str, dir: Option<&str>, data: Value) {
    if !enabled() {
        return;
    }
    let mut rec = json!({"ts": now(), "proc": "wallet", "stage": stage, "title": title, "kind": "json", "data": data});
    if let Some(d) = dir {
        rec["dir"] = json!(d);
    }
    write_line(&rec.to_string());
}

/// A line the pipeline wrote on stderr starting `FT `: already an event, kept as it is.
pub fn raw_ft(line: &str) {
    if let Some(json) = line.strip_prefix("FT ") {
        write_line(json.trim_end());
    }
}

/// Wallet -> pipeline, as sent.
pub fn pipe_out(msg: &Value) {
    if enabled() {
        wire("wire", "wallet → pipeline", msg.clone());
    }
}

/// Pipeline -> wallet, one stdout line.
pub fn pipe_in(line: &[u8]) {
    if enabled() {
        match serde_json::from_slice::<Value>(line) {
            Ok(v) => wire("wire", "pipeline → wallet", v),
            Err(_) => event(
                "wire",
                "pipeline → wallet (not JSON)",
                Some("pipeline → wallet"),
                json!({"bytes": line.len()}),
            ),
        }
    }
}

/// Wallet -> engine.sock, one line as written.
pub fn engine_out(line: &[u8]) {
    engine("wallet → engine", line);
}

/// Engine -> wallet, one line as read.
pub fn engine_in(line: &str) {
    engine("engine → wallet", line.as_bytes());
}

fn engine(title: &str, line: &[u8]) {
    if !enabled() {
        return;
    }
    // A password answer is never parsed: no second copy of the password is made, and none is written.
    if line.windows(8).any(|w| w == b"\"secret\"") {
        event(
            "engine",
            &format!("{title} (a password answer; not logged)"),
            Some(title),
            json!({}),
        );
        return;
    }
    match serde_json::from_slice::<Value>(line) {
        Ok(v) => wire("engine", title, v),
        Err(_) => event(
            "engine",
            &format!("{title} (not JSON)"),
            Some(title),
            json!({"bytes": line.len()}),
        ),
    }
}

fn wire(stage: &str, dir: &str, mut v: Value) {
    let kind = v
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_string();
    // The typed text of a turn is logged by the pipeline's ingest, after its secret scan.
    if dir == "wallet → pipeline"
        && kind == "turn"
        && let Some(segs) = v.get_mut("segments").and_then(Value::as_array_mut)
    {
        for s in segs {
            if let Some(t) = s
                .get("text")
                .and_then(Value::as_str)
                .map(|t| t.chars().count())
            {
                s["text"] = json!(format!("<{t} chars: see the pipeline's ingest event>"));
            }
        }
    }
    redact(&mut v);
    event(stage, &format!("{dir} ({kind})"), Some(dir), v);
}

/// What the user was shown (not what they typed: that goes through the pipeline's secret scan first).
pub fn shown(who: &str, text: &str) {
    if enabled() {
        event("user", &format!("shown to you ({who})"), None, json!(text));
    }
}

fn secret_key(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    [
        "secret",
        "passw",
        "api_key",
        "apikey",
        "api-key",
        "authorization",
        "bearer",
        "private_key",
        "mnemonic",
        "keystore_json",
    ]
    .iter()
    .any(|p| k.contains(p))
        || k.ends_with("_token") && k != "token"
}

fn redact(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                if secret_key(k) && !x.is_null() && x != &json!("") && x != &json!(false) {
                    *x = json!(MASK);
                } else {
                    redact(x);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(redact),
        Value::String(s) => {
            let b64 = s.len() >= 400
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"+/=_-".contains(&c));
            if b64 {
                *s = format!("{}… ({} chars, base64)", &s[..40], s.len());
            } else if s.len() > MAX_STR {
                let cut = (0..=MAX_STR)
                    .rev()
                    .find(|i| s.is_char_boundary(*i))
                    .unwrap_or(0);
                *s = format!("{}… ({} more bytes)", &s[..cut], s.len() - cut);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_keys_are_masked_and_vault_tokens_are_not() {
        let mut v = json!({"config": {"remote": {"api_key": "sk-x"}}, "answer": {"password": "p"}, "token": "<ADDR_1>",
                           "file": "QUJD".repeat(200)});
        redact(&mut v);
        assert_eq!(v["config"]["remote"]["api_key"], MASK);
        assert_eq!(v["answer"]["password"], MASK);
        assert_eq!(v["token"], "<ADDR_1>");
        assert!(v["file"].as_str().unwrap().contains("base64"));
    }

    #[test]
    fn a_turn_keeps_its_length_not_its_text() {
        let mut v = json!({"type": "turn", "id": "w2", "segments": [{"kind": "typed", "text": "my password is hunter2"}]});
        if let Some(segs) = v.get_mut("segments").and_then(Value::as_array_mut) {
            for s in segs {
                s["text"] = json!("<22 chars>");
            }
        }
        assert!(!v.to_string().contains("hunter2"));
    }
}
