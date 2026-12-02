//! An external agent's plan (docs/AGENT-INBOX.md, policy engine D186, D187): the wallet's
//! second input. A coding agent (Claude Code, Codex, ...) writes a plan file, the script it wrote
//! and the user's own words, and runs `wallet submit` (`submit.rs`). That opens this wallet in a
//! window of its own with `--run-plan`; the user is asked first, then the plan goes to the
//! pipeline child as an `agent` message and everything runs as for a typed message (the check,
//! `act()`, the engine's card). The outcome goes back as one `result` line in the plan's
//! `result.json`, which `wallet submit` prints.
//!
//! Nothing listens: there is no socket, no agent key and nothing to pair. Each plan is its own
//! window and its own yes.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

const MAX_FILE: u64 = 1 << 20;
const MAX_SCRIPT: usize = 8000;
const MAX_TEXT: usize = 4000;

/// One plan `wallet submit` handed to this window.
pub(crate) struct Plan {
    pub(crate) script: String,
    pub(crate) user_text: String,
    /// The agent's name for itself (`[a-z0-9._-]{1,32}`), shown to the user; never checked.
    pub(crate) name: String,
    /// The `wallet submit` process waiting for the result.
    pub(crate) waiter: Option<i32>,
    /// Where the `result` line goes: `result.json` in the plan's private folder.
    pub(crate) result: PathBuf,
}

/// The plan being run: the pipeline message's id, where its answer goes, and whether the
/// pipeline has replied (then the engine's answers decide the outcome).
pub(crate) struct Job {
    pub(crate) id: String,
    pub(crate) result: PathBuf,
    pub(crate) waiter: Option<i32>,
    pub(crate) replied: bool,
}

/// Whether the `wallet submit` process is still waiting: false once it has exited (an agent
/// that gave up must not have its plan run later).
pub(crate) fn waiting(waiter: Option<i32>) -> bool {
    waiter.is_none_or(|pid| {
        // SAFETY: signal 0 only checks that the process exists; EPERM means it does.
        let rc = unsafe { libc::kill(pid, 0) };
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    })
}

/// The one `result` line, written whole to `path` (0600) through a temporary file and a
/// rename, so `wallet submit` never reads half of it.
pub(crate) fn answer(path: &Path, outcome: &str, results: &[Value], message: &str) {
    let mut msg = json!({"type": "result", "outcome": outcome, "results": results});
    if !message.is_empty() {
        msg["message"] = json!(message.chars().take(300).collect::<String>());
    }
    let _ = write_private(path, format!("{msg}\n").as_bytes());
}

pub(crate) fn uid() -> u32 {
    // SAFETY: getuid has no preconditions and can't fail.
    unsafe { libc::getuid() }
}

/// Creates `dir` (0700) if missing, and refuses it unless it is this user's directory with no
/// group or other bits.
pub(crate) fn private_dir(dir: &Path) -> Result<()> {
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
            "{} must be a directory of this user's with mode 0700",
            dir.display()
        );
    }
    Ok(())
}

/// The checks every plan's script and words get, from the socket or from `wallet submit`.
fn check_texts(script: &str, text: &str) -> Result<(), String> {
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
    Ok(())
}

/// A plan file for `wallet submit` (docs/AGENT-INBOX.md section 6): exactly `script` and
/// `user_text`, and optionally `agent`, the agent's name for itself (`[a-z0-9._-]{1,32}`).
/// Returns the script, the words and the name (`agent` when none is given).
pub(crate) fn parse_submission(bytes: &[u8]) -> Result<(String, String, String), String> {
    if bytes.len() as u64 > MAX_FILE {
        return Err("the plan file is over 1 MiB".into());
    }
    let v: Value =
        serde_json::from_slice(bytes).map_err(|_| "the plan file isn't JSON".to_string())?;
    let o = v.as_object().ok_or("the plan file isn't a JSON object")?;
    if o.keys()
        .any(|k| !matches!(k.as_str(), "script" | "user_text" | "agent"))
    {
        return Err("a plan file has only script, user_text and agent".into());
    }
    let (Some(script), Some(text)) = (
        o.get("script").and_then(Value::as_str),
        o.get("user_text").and_then(Value::as_str),
    ) else {
        return Err("script and user_text are strings".into());
    };
    let name = match o.get("agent") {
        None => "agent".to_string(),
        Some(Value::String(n)) if valid_name(n) => n.clone(),
        Some(_) => {
            return Err("agent is a name of 1-32 characters from a-z, 0-9, ., _ and -".into());
        }
    };
    check_texts(script, text)?;
    Ok((script.to_string(), text.to_string(), name))
}

pub(crate) fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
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

/// Writes `bytes` to `path` (mode 0600) through a new temporary file and a rename.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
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
        "partial" // some went through: the agent must not simply retry them all (D159)
    } else if codes
        .iter()
        .any(|c| matches!(*c, "declined" | "cancelled" | "canceled"))
    {
        "cancelled"
    } else {
        "denied"
    }
}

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
    use std::os::unix::fs::PermissionsExt;

    fn short_dir() -> PathBuf {
        let tag = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let d = PathBuf::from(format!("/tmp/efa{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn control_and_hidden_characters_are_refused() {
        let plan = |script: &str, text: &str| {
            parse_submission(
                json!({"script": script, "user_text": text})
                    .to_string()
                    .as_bytes(),
            )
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
    fn an_open_directory_is_refused() {
        let dir = short_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_dir(&dir).is_err());
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(private_dir(&dir).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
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

    /// D186: a plan file's waiter is the `wallet submit` process; once it has exited, the
    /// plan isn't run.
    #[test]
    fn a_gone_submitter_is_noticed() {
        assert!(waiting(Some(std::process::id() as i32)));
        assert!(waiting(None));
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id() as i32;
        child.wait().unwrap();
        assert!(!waiting(Some(pid)));
    }

    /// D186: the result file holds exactly one `result` line, mode 0600.
    #[test]
    fn a_plan_file_is_answered_in_its_result_file() {
        let dir = short_dir();
        private_dir(&dir).unwrap();
        let path = dir.join("result.json");
        answer(&path, "sent", &[json!({"intent": "pay", "code": "ok"})], "");
        let got: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            got,
            json!({"type": "result", "outcome": "sent", "results": [{"intent": "pay", "code": "ok"}]})
        );
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D186: a plan file has only script, user_text and an optional agent name, with the
    /// socket's checks on both texts.
    #[test]
    fn a_plan_file_is_read_strictly() {
        let ok = br#"{"script": "status()", "user_text": "what is my balance"}"#;
        assert_eq!(
            parse_submission(ok).unwrap(),
            (
                "status()".into(),
                "what is my balance".into(),
                "agent".into()
            )
        );
        let named = br#"{"script": "status()", "user_text": "hi", "agent": "claude-code"}"#;
        assert_eq!(parse_submission(named).unwrap().2, "claude-code");
        for bad in [
            &br#"{"script": "status()"}"#[..],
            br#"{"script": "status()", "user_text": "hi", "key": "x"}"#,
            br#"{"script": "status()", "user_text": "hi", "agent": "Claude Code"}"#,
            br#"{"script": "", "user_text": "hi"}"#,
            br#"{"script": "status()", "user_text": "hi[2J"}"#,
            br#"["status()"]"#,
            b"not json",
        ] {
            assert!(
                parse_submission(bad).is_err(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }
}
