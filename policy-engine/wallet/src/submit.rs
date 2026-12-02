//! `wallet submit PLAN.json` (policy engine D186, docs/AGENT-INBOX.md section 6): how a coding
//! agent hands a script to the wallet from its shell, with no socket and no wallet already open.
//!
//! The agent writes a plan file (`{"script", "user_text", "agent"?}`) and runs `wallet submit`.
//! That command never talks to the engine and never draws the wallet. It:
//! 1. checks the plan file as the agent socket checks a plan;
//! 2. copies it into a new private folder (0700, the file 0600) with its own pid as the waiter;
//! 3. opens the wallet in a NEW terminal window running the fixed command
//!    `wallet --run-plan <folder>`: on macOS through `open` (LaunchServices, so the agent's
//!    shell is not its parent), on Linux through a terminal emulator started by a shell that
//!    exits at once, so the window is not a descendant of the agent either;
//! 4. waits for `result.json` in that folder and prints it: the outcome and a code per request.
//!
//! The window is the user's: the agent can't read it or type into it. It asks the user first
//! ("An agent asks"), then runs the plan exactly as the socket's plans run: the pipeline child,
//! the gate's check, the engine's card and the keystore password.

use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::agent;

/// How long `wallet submit` waits for the user by default: the agent socket's limit.
const WAIT: Duration = Duration::from_secs(600);
/// How long the wallet's window has to start and write its result before an early `error`.
const POLL: Duration = Duration::from_millis(250);

const USAGE: &str = "wallet submit [--wait SECONDS] [--no-window] PLAN.json   (PLAN.json may be - for stdin)

Hands an agent's plan to the wallet in a new terminal window and prints the result:
  {\"type\":\"result\",\"outcome\":\"sent|partial|denied|cancelled|busy|error\",\"results\":[{\"intent\",\"code\"}],\"message\"?}
The plan file is {\"script\": \"<wallet script>\", \"user_text\": \"<the user's words>\", \"agent\": \"<name>\"?}.
Exit status: 0 sent, 1 partial, denied or cancelled, 2 busy, error or no answer in time.
--no-window prints the command for the user to run instead of opening a window.";

/// Entry point for `wallet submit ...`; returns the exit status.
pub(crate) fn main(args: &[String]) -> i32 {
    // Installed setgid, this process needs no group: it never opens engine.sock.
    if let Err(e) = crate::drop_group() {
        return fail(&format!("{e:#}"));
    }
    let (mut wait, mut window, mut file) = (WAIT, true, None);
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--wait" => match args.next().and_then(|s| s.parse::<u64>().ok()) {
                Some(s) if s > 0 => wait = Duration::from_secs(s),
                _ => return fail("--wait needs a number of seconds"),
            },
            "--no-window" => window = false,
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            f if file.is_none() && (f == "-" || !f.starts_with('-')) => file = Some(f.to_string()),
            other => {
                return fail(&format!(
                    "unknown argument {other:?}; see wallet submit --help"
                ));
            }
        }
    }
    let Some(file) = file else {
        return fail("no plan file; see wallet submit --help");
    };
    match submit(&file, wait, window) {
        Ok(result) => {
            println!("{result}");
            exit_code(result["outcome"].as_str().unwrap_or("error"))
        }
        Err(e) => fail(&format!("{e:#}")),
    }
}

fn fail(message: &str) -> i32 {
    println!(
        "{}",
        json!({"type": "result", "outcome": "error", "results": [], "message": message})
    );
    2
}

pub(crate) fn exit_code(outcome: &str) -> i32 {
    match outcome {
        "sent" => 0,
        "partial" | "denied" | "cancelled" => 1,
        _ => 2,
    }
}

fn submit(file: &str, wait: Duration, window: bool) -> Result<Value> {
    let mut bytes = Vec::new();
    let limit = (1u64 << 20) + 1;
    if file == "-" {
        std::io::stdin().take(limit).read_to_end(&mut bytes)?;
    } else {
        std::fs::File::open(file)
            .with_context(|| format!("opening {file}"))?
            .take(limit)
            .read_to_end(&mut bytes)?;
    }
    let (script, user_text, name) = agent::parse_submission(&bytes).map_err(anyhow::Error::msg)?;
    let job = new_job()?;
    let plan = json!({"script": script, "user_text": user_text, "agent": name,
                      "waiter": std::process::id()});
    agent::write_private(&job.join("plan.json"), format!("{plan}\n").as_bytes())?;
    let exe = std::env::current_exe().context("finding the wallet binary")?;
    let opened = if window {
        open_window(&exe, &job)
    } else {
        Err(anyhow::anyhow!("--no-window"))
    };
    if let Err(e) = opened {
        eprintln!(
            "Couldn't open a window for the wallet ({e:#}). Ask the user to run, in their own terminal:\n  {} --run-plan {}",
            exe.display(),
            job.display()
        );
    }
    let result = wait_for(&job.join("result.json"), wait);
    if result.is_some() {
        let _ = std::fs::remove_dir_all(&job);
    }
    Ok(result.unwrap_or_else(|| {
        json!({"type": "result", "outcome": "error", "results": [],
               "message": format!("no answer from the wallet within {} s; the user may still be deciding in its window, so don't submit this plan again", wait.as_secs())})
    }))
}

/// Polls for the result file; `None` once `wait` has passed.
fn wait_for(path: &Path, wait: Duration) -> Option<Value> {
    let until = Instant::now() + wait;
    while Instant::now() < until {
        if let Ok(bytes) = std::fs::read(path) {
            return Some(read_result(&bytes));
        }
        std::thread::sleep(POLL);
    }
    None
}

/// The wallet's result line, passed on only in its own shape.
fn read_result(bytes: &[u8]) -> Value {
    let bad = || json!({"type": "result", "outcome": "error", "results": [], "message": "the wallet's result couldn't be read"});
    let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
        return bad();
    };
    let ok = v["type"] == "result"
        && v["outcome"].as_str().is_some_and(|o| {
            ["sent", "partial", "denied", "cancelled", "busy", "error"].contains(&o)
        })
        && v["results"].is_array()
        && v.as_object().is_some_and(|o| {
            o.keys()
                .all(|k| matches!(k.as_str(), "type" | "outcome" | "results" | "message"))
        });
    if ok { v } else { bad() }
}

/// `$XDG_RUNTIME_DIR/ef-wallet/jobs`, else `<tempdir>/ef-wallet-<uid>/jobs`, both 0700.
fn jobs_dir() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_RUNTIME_DIR").filter(|p| !p.is_empty()) {
        Some(b) => PathBuf::from(b).join("ef-wallet"),
        None => std::env::temp_dir().join(format!("ef-wallet-{}", agent::uid())),
    };
    agent::private_dir(&base)?;
    let jobs = base.join("jobs");
    agent::private_dir(&jobs)?;
    // Folders a `wallet submit` gave up on (no answer in time) go after a day.
    if let Ok(entries) = std::fs::read_dir(&jobs) {
        for e in entries.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > Duration::from_secs(24 * 3600));
            if old {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    Ok(jobs)
}

/// A new folder for one plan, named by 16 random bytes; `create` fails if it exists.
fn new_job() -> Result<PathBuf> {
    let mut tag = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut tag)?;
    let name: String = tag.iter().map(|b| format!("{b:02x}")).collect();
    let job = jobs_dir()?.join(name);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&job)
        .with_context(|| format!("creating {}", job.display()))?;
    Ok(job)
}

/// A plan `wallet submit` left for this window (`wallet --run-plan DIR`). The folder and the
/// file must be this user's and closed to everyone else, as the agent socket's folder is.
pub(crate) fn load(dir: &Path) -> Result<agent::Plan> {
    let m = std::fs::symlink_metadata(dir).with_context(|| format!("opening {}", dir.display()))?;
    if !m.is_dir() || m.uid() != agent::uid() || m.mode() & 0o077 != 0 {
        bail!("{} isn't a private folder of this user's", dir.display());
    }
    let path = dir.join("plan.json");
    let m =
        std::fs::symlink_metadata(&path).with_context(|| format!("opening {}", path.display()))?;
    if !m.is_file() || m.uid() != agent::uid() || m.mode() & 0o077 != 0 {
        bail!("{} isn't a private file of this user's", path.display());
    }
    let bytes = std::fs::read(&path)?;
    let v: Value = serde_json::from_slice(&bytes).context("the plan file isn't JSON")?;
    let waiter = v["waiter"]
        .as_i64()
        .and_then(|p| i32::try_from(p).ok())
        .filter(|p| *p > 0);
    let mut plan = v;
    if let Some(o) = plan.as_object_mut() {
        o.remove("waiter");
    }
    let (script, user_text, name) =
        agent::parse_submission(plan.to_string().as_bytes()).map_err(anyhow::Error::msg)?;
    // A key of this window's own: its yes covers this plan and this window only.
    let mut key = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut key)?;
    Ok(agent::Plan {
        script,
        user_text,
        agent: agent::Identity {
            name,
            key: key.iter().map(|b| format!("{b:02x}")).collect(),
            pid: waiter,
        },
        conn: agent::Back::File {
            path: dir.join("result.json"),
            waiter,
        },
    })
}

/// Tells a waiting `wallet submit` that the window couldn't take its plan.
pub(crate) fn refuse(dir: &Path, message: &str) {
    let mut back = agent::Back::File {
        path: dir.join("result.json"),
        waiter: None,
    };
    agent::answer(&mut back, "error", &[], message);
}

/// Single-quotes `s` for `sh`.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Opens a new terminal window running `exe --run-plan job`. The command is fixed: nothing the
/// agent wrote goes into it but the folder this process made.
fn open_window(exe: &Path, job: &Path) -> Result<()> {
    let run = format!(
        "{} --run-plan {}",
        sh_quote(&exe.to_string_lossy()),
        sh_quote(&job.to_string_lossy())
    );
    if cfg!(target_os = "macos") {
        // A .command file opens in Terminal (or the app EF_WALLET_TERMINAL names) through
        // LaunchServices: no AppleScript, so no Automation permission over the terminal.
        let script = job.join("open.command");
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&script)
            .and_then(|mut f| {
                use std::io::Write;
                writeln!(f, "#!/bin/sh\nexec {run}")
            })?;
        let app = std::env::var("EF_WALLET_TERMINAL").unwrap_or_else(|_| "Terminal".into());
        let ok = Command::new("open")
            .args(["-a", &app])
            .arg(&script)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .success();
        if !ok {
            bail!("`open -a {app}` failed");
        }
        return Ok(());
    }
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        bail!("no desktop session (neither DISPLAY nor WAYLAND_DISPLAY is set)");
    }
    let terminals: Vec<(String, &str)> = match std::env::var("EF_WALLET_TERMINAL") {
        Ok(t) if !t.is_empty() => vec![(t, "-e")],
        _ => [
            ("x-terminal-emulator", "-e"),
            ("gnome-terminal", "--"),
            ("konsole", "-e"),
            ("xfce4-terminal", "-x"),
            ("kitty", ""),
            ("alacritty", "-e"),
            ("foot", ""),
            ("xterm", "-e"),
        ]
        .into_iter()
        .map(|(t, f)| (t.to_string(), f))
        .collect(),
    };
    for (term, flag) in terminals {
        if !on_path(&term) {
            continue;
        }
        // `sh` starts the terminal in the background and exits, so the window is re-parented
        // away from the agent's shell: under Yama ptrace_scope 1 the agent can't trace it.
        let line = format!(
            "{} {} sh -c {} >/dev/null 2>&1 &",
            sh_quote(&term),
            flag,
            sh_quote(&run)
        );
        let ok = Command::new("sh")
            .args(["-c", &line])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .success();
        if ok {
            return Ok(());
        }
    }
    bail!("no terminal emulator found (set EF_WALLET_TERMINAL)")
}

fn on_path(cmd: &str) -> bool {
    if cmd.contains('/') {
        return Path::new(cmd).is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_follow_the_outcome() {
        assert_eq!(exit_code("sent"), 0);
        for o in ["partial", "denied", "cancelled"] {
            assert_eq!(exit_code(o), 1);
        }
        for o in ["busy", "error", "anything"] {
            assert_eq!(exit_code(o), 2);
        }
    }

    #[test]
    fn only_a_result_is_passed_on() {
        let ok = br#"{"type":"result","outcome":"sent","results":[{"intent":"pay","code":"ok"}]}"#;
        assert_eq!(read_result(ok)["outcome"], "sent");
        for bad in [
            &br#"{"type":"result","outcome":"won","results":[]}"#[..],
            br#"{"type":"result","outcome":"sent","results":[],"balance":"9 ETH"}"#,
            br#"{"type":"plan"}"#,
            b"garbage",
        ] {
            let r = read_result(bad);
            assert_eq!(r["outcome"], "error", "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn quoting_keeps_a_path_one_word() {
        assert_eq!(sh_quote("/tmp/a b"), "'/tmp/a b'");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
    }

    /// D186: `--run-plan` takes a folder only if it and its plan are private, and reads the
    /// plan with the same checks as `wallet submit`.
    #[test]
    fn a_job_folder_is_loaded_only_when_private() {
        let job = new_job().unwrap();
        let plan = json!({"script": "status()", "user_text": "my balance", "agent": "codex",
                          "waiter": std::process::id()});
        agent::write_private(&job.join("plan.json"), plan.to_string().as_bytes()).unwrap();
        let p = load(&job).unwrap();
        assert_eq!(
            (p.script.as_str(), p.user_text.as_str()),
            ("status()", "my balance")
        );
        assert_eq!(p.agent.name, "codex");
        assert_eq!(p.agent.key.len(), 64);
        assert!(matches!(
            p.conn,
            agent::Back::File {
                waiter: Some(_),
                ..
            }
        ));

        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&job, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(load(&job).is_err(), "an open folder is refused");
        std::fs::set_permissions(&job, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(
            job.join("plan.json"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(load(&job).is_err(), "an open plan file is refused");

        refuse(&job, "no");
        let r: Value =
            serde_json::from_slice(&std::fs::read(job.join("result.json")).unwrap()).unwrap();
        assert_eq!(r["outcome"], "error");
        let _ = std::fs::remove_dir_all(&job);
    }
}
