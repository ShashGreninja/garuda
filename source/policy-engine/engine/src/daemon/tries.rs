//! Wrong-password backoff (BUG-04). The client answers its own prompts, so without this
//! every request is three free guesses. Kept in `tries.json` next to the store: it survives
//! a restart, and a request that saves an older copy of the store can't reset it. Callers
//! hold `Ctx::busy`, so there is one writer.
//!
//! It fails closed (D202): a `tries.json` that exists but can't be read or parsed locks every
//! password for `MAX_WAIT` from when it last changed, instead of counting as no wrong guesses.
//! Removing the file is the manual reset (as the engine user; in demo mode, as the user).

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

/// The kinds of password counted; a damaged file locks each of them.
const KINDS: [&str; 2] = ["policy", "keystore"];

#[derive(Default, Clone, Copy, Serialize, Deserialize)]
struct Count {
    wrong: u32,
    until: u64,
}

fn file(store: &Path) -> PathBuf {
    store.with_file_name("tries.json")
}

/// The file's counts: none when it doesn't exist; every kind locked when it can't be read.
fn from_file(store: &Path) -> BTreeMap<String, Count> {
    let path = file(store);
    let parsed = match std::fs::read(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return BTreeMap::new(),
        Err(e) => Err(e.to_string()),
        Ok(b) => serde_json::from_slice(&b).map_err(|e| e.to_string()),
    };
    parsed.unwrap_or_else(|why| {
        eprintln!(
            "{} is damaged ({why}); every password is locked for {MAX_WAIT} s",
            path.display()
        );
        let since = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or_else(now, |d| d.as_secs());
        let locked = Count {
            wrong: FREE,
            until: since.saturating_add(MAX_WAIT),
        };
        KINDS.iter().map(|k| (k.to_string(), locked)).collect()
    })
}

fn load(store: &Path) -> BTreeMap<String, Count> {
    from_file(store)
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
    let until = load(store).get(kind).map_or(0, |c| c.until);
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
    let mut all = load(store);
    let c = all.entry(kind.into()).or_default();
    c.wrong = c.wrong.saturating_add(1);
    telemetry::count("ef_engine_password_failures_total", &[("kind", kind)]);
    if c.wrong >= FREE {
        telemetry::count("ef_engine_password_lockouts_total", &[("kind", kind)]);
        let doublings = (c.wrong - FREE).min(10);
        c.until = now() + (FIRST_WAIT << doublings).min(MAX_WAIT);
    }
    eprintln!("wrong {kind} password ({} in a row)", c.wrong);
    save(store, &all)?;
    check(store, kind)
}

pub fn right(store: &Path, kind: &str) -> Result<(), Stop> {
    let mut all = load(store);
    if all.remove(kind).is_some() {
        save(store, &all)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("pe-tries-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join("store.json");
        (dir, store)
    }

    // regression: D202 DR-ENG-1
    #[test]
    fn a_damaged_file_locks_every_password_instead_of_counting_none() {
        let (dir, store) = fresh("damaged");
        std::fs::write(file(&store), b"{not json").unwrap();
        for kind in KINDS {
            assert_eq!(check(&store, kind).unwrap_err().code, "locked", "{kind}");
        }
        // The lock runs from when the file was damaged, so it ends; a right guess then repairs it.
        let mut all = BTreeMap::new();
        all.insert("policy".to_string(), Count { wrong: 0, until: 0 });
        std::fs::write(file(&store), serde_json::to_vec(&all).unwrap()).unwrap();
        assert!(check(&store, "policy").is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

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
        assert_eq!(load(&store)["policy"].wrong, 3);
        let e = wrong(&store, "policy").unwrap_err();
        assert!(e.message.contains("in 60 s"), "{}", e.message);
        for _ in 0..20 {
            let _ = wrong(&store, "policy");
        }
        assert!(load(&store)["policy"].until <= now() + MAX_WAIT);
        right(&store, "policy").unwrap();
        assert!(check(&store, "policy").is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
