//! `export history` (D132): saves what the engine answered for a `log` query with
//! `format` `csv` or `json` to a new file in `~/wallet-exports`.
//!
//! The engine writes the CSV; the wallet only stores the text. The folder is `0700` and each
//! file `0600`, created new (never overwriting) and never through a symlink. The wallet runs as
//! the user here (setgid mode drops `pe-clients` right after connecting), so the file is theirs.

use std::fs::{DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// One saved export.
#[derive(Debug, PartialEq)]
pub struct Saved {
    pub path: PathBuf,
    pub rows: u64,
    /// The engine left rows out to fit one answer (`MAX_LOG_ROWS`, `MAX_LINE`).
    pub truncated: bool,
}

/// `$HOME/wallet-exports`.
pub fn dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join("wallet-exports"))
}

/// Writes the engine's answer (`{"format", "rows", "truncated", "csv" | "data"}`) to a new
/// `history-<UTC date>-<time>.<csv|json>` in `dir`. `now` is Unix seconds.
pub fn save(dir: &Path, answer: &Value, now: u64) -> Result<Saved> {
    let (ext, body) = match answer["format"].as_str() {
        Some("csv") => (
            "csv",
            answer["csv"]
                .as_str()
                .context("the engine's CSV answer has no text")?
                .to_string(),
        ),
        Some("json") => (
            "json",
            serde_json::to_string_pretty(&answer["data"])? + "\n",
        ),
        _ => bail!("the engine didn't answer with an export"),
    };
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        bail!("{} is not a folder", dir.display());
    }
    let days = (now / 86_400) as i64;
    let secs = now % 86_400;
    let stamp = format!(
        "{}-{:02}{:02}{:02}",
        crate::home::civil(days).replace('-', ""),
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    );
    for n in 1..=99 {
        let name = if n == 1 {
            format!("history-{stamp}.{ext}")
        } else {
            format!("history-{stamp}-{n}.{ext}")
        };
        let path = dir.join(name);
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path);
        match file {
            Ok(mut f) => {
                f.write_all(body.as_bytes())?;
                f.sync_all()?;
                return Ok(Saved {
                    path,
                    rows: answer["rows"].as_u64().unwrap_or(0),
                    truncated: answer["truncated"].as_bool().unwrap_or(false),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("writing {}", path.display())),
        }
    }
    bail!("too many exports this second in {}", dir.display())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wallet-export-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn csv_and_json_are_saved_privately_and_never_overwritten() {
        let d = tmp("save");
        let csv = json!({"format": "csv", "rows": 1, "truncated": false, "csv": "a,b\n1,2\n"});
        // 2026-06-01 12:34:56 UTC
        let now = 1_780_317_296;
        let a = save(&d, &csv, now).unwrap();
        assert_eq!(a.path, d.join("history-20260601-123456.csv"));
        assert_eq!(std::fs::read_to_string(&a.path).unwrap(), "a,b\n1,2\n");
        let b = save(&d, &csv, now).unwrap();
        assert_eq!(b.path, d.join("history-20260601-123456-2.csv"));
        let j =
            json!({"format": "json", "rows": 2, "truncated": true, "data": [{"x": 1}, {"x": 2}]});
        let c = save(&d, &j, now).unwrap();
        assert!(c.truncated && c.rows == 2 && c.path.extension().unwrap() == "json");
        let back: Value = serde_json::from_str(&std::fs::read_to_string(&c.path).unwrap()).unwrap();
        assert_eq!(back, json!([{"x": 1}, {"x": 2}]));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&d), mode(&a.path)), (0o700, 0o600));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_plain_answer_or_a_symlinked_target_is_refused() {
        let d = tmp("refuse");
        assert!(save(&d, &json!([{"x": 1}]), 0).is_err());
        std::fs::create_dir_all(&d).unwrap();
        let target = d.join("elsewhere");
        std::os::unix::fs::symlink(&target, d.join("history-19700101-000000.csv")).unwrap();
        let s = save(&d, &json!({"format": "csv", "csv": "x\n"}), 0).unwrap();
        // The symlink is left alone and the export goes to the next name.
        assert_eq!(s.path, d.join("history-19700101-000000-2.csv"));
        assert!(!target.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
