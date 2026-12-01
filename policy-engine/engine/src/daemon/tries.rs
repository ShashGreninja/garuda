//! Wrong-password backoff (BUG-04). The client answers its own prompts, so without this
//! every request is three free guesses. Kept in `tries.json` next to the store: it survives
//! a restart, and a request that saves an older copy of the store can't reset it. Callers
//! hold `Ctx::busy`, so there is one writer.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::conn::{Stop, stop};
use crate::store::now;

/// Wrong guesses in a row before the first wait.
const FREE: u32 = 3;
const FIRST_WAIT: u64 = 30;
/// The longest wait. A hostile client can keep the user waiting this long at a time, so
/// it stays short; it still holds guessing to about 100 a day.
const MAX_WAIT: u64 = 900;

#[derive(Default, Serialize, Deserialize)]
struct Count {
    wrong: u32,
    until: u64,
}

fn file(store: &Path) -> PathBuf {
    store.with_file_name("tries.json")
}

/// The kinds a password is counted for.
const KINDS: [&str; 2] = ["policy", "keystore"];

/// The counts, or a refusal. A missing file is no wrong guesses yet. A file that can't be read
/// refuses every password until it can, and a corrupt one is kept aside and replaced by a full
/// wait for every kind: before, either read as zero guesses, so breaking the file reset the
/// backoff (security audit M9, pentest DR-ENG-1).
fn load(store: &Path) -> Result<BTreeMap<String, Count>, Stop> {
    let path = file(store);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => {
            return Err(stop(
                "locked",
                format!(
                    "{} can't be read ({e}); no password is tried until it can",
                    path.display()
                ),
            ));
        }
    };
    if let Ok(all) = serde_json::from_slice(&bytes) {
        return Ok(all);
    }
    eprintln!(
        "{} is corrupt: every password waits {MAX_WAIT} s",
        path.display()
    );
    let _ = std::fs::rename(&path, path.with_extension("corrupt"));
    let until = now() + MAX_WAIT;
    let all: BTreeMap<String, Count> = (KINDS.iter())
        .map(|k| (k.to_string(), Count { wrong: FREE, until }))
        .collect();
    save(store, &all)?;
    Ok(all)
}

fn save(store: &Path, all: &BTreeMap<String, Count>) -> Result<(), Stop> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = file(store);
    let tmp = path.with_extension("tmp");
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        std::io::Write::write_all(&mut f, &serde_json::to_vec(all)?)?;
        f.sync_all()?;
        std::fs::rename(&tmp, &path)
    };
    write().map_err(|e| stop("engine_error", format!("{}: {e}", path.display())))
}

/// Refused with `locked` while `kind`'s wait runs.
pub fn check(store: &Path, kind: &str) -> Result<(), Stop> {
    let until = load(store)?.get(kind).map_or(0, |c| c.until);
    let now = now();
    if now < until {
        return Err(stop(
            "locked",
            format!(
                "too many wrong {kind} passwords; try again in {} s",
                until - now
            ),
        ));
    }
    Ok(())
}

/// Counts a wrong guess, then answers as `check` does, so a prompt loop stops at once.
pub fn wrong(store: &Path, kind: &str) -> Result<(), Stop> {
    let mut all = load(store)?;
    let c = all.entry(kind.into()).or_default();
    c.wrong = c.wrong.saturating_add(1);
    if c.wrong >= FREE {
        let doublings = (c.wrong - FREE).min(10);
        c.until = now() + (FIRST_WAIT << doublings).min(MAX_WAIT);
    }
    eprintln!("wrong {kind} password ({} in a row)", c.wrong);
    save(store, &all)?;
    check(store, kind)
}

pub fn right(store: &Path, kind: &str) -> Result<(), Stop> {
    let mut all = load(store)?;
    if all.remove(kind).is_some() {
        save(store, &all)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // regression: D90 BUG-04
    #[test]
    fn waits_grow_after_three_and_a_right_guess_resets() {
        let dir = std::env::temp_dir().join(format!("pe-tries-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join("store.json");
        assert!(wrong(&store, "policy").is_ok());
        assert!(wrong(&store, "policy").is_ok());
        let e = wrong(&store, "policy").unwrap_err();
        assert_eq!(e.code, "locked");
        assert!(e.message.contains("try again in 30 s"), "{}", e.message);
        // Another kind is counted on its own; a restart reads the same file.
        assert!(check(&store, "keystore").is_ok());
        assert_eq!(load(&store).unwrap()["policy"].wrong, 3);
        let e = wrong(&store, "policy").unwrap_err();
        assert!(e.message.contains("in 60 s"), "{}", e.message);
        for _ in 0..20 {
            let _ = wrong(&store, "policy");
        }
        assert!(load(&store).unwrap()["policy"].until <= now() + MAX_WAIT);
        right(&store, "policy").unwrap();
        assert!(check(&store, "policy").is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A corrupt `tries.json` starts a full wait instead of reading as no guesses, and one that
    /// can't be read refuses every password (security audit M9, pentest DR-ENG-1).
    // regression: D167
    #[test]
    fn a_broken_tries_file_fails_closed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("pe-tries-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join("store.json");
        std::fs::write(file(&store), "{not json").unwrap();
        for kind in KINDS {
            assert_eq!(check(&store, kind).unwrap_err().code, "locked", "{kind}");
        }
        assert!(file(&store).with_extension("corrupt").exists());
        // Unreadable (root reads anything, so only checked as another user).
        // SAFETY: getuid has no preconditions.
        if unsafe { libc::getuid() } != 0 {
            std::fs::set_permissions(file(&store), std::fs::Permissions::from_mode(0o000)).unwrap();
            assert_eq!(check(&store, "policy").unwrap_err().code, "locked");
            std::fs::set_permissions(file(&store), std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
