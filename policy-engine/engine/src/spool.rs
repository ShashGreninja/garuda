//! f030203. The pipeline → engine spool (HANDOFF-PLAN.md, D29, D59).
//!
//! `inbox/` is `1730` and group `pe-submit`: the pipeline (the human's login user) creates
//! `.<uuid>.tmp`, fsyncs and renames it to `<uuid>.json`; it can't list or read the folder.
//! `claim` copies the oldest request into `processing/`, the engine's own 0600 file, and
//! unlinks the inbox entry. The copy is read once (F1) and moved to `done/` or `rejected/`.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};

use crate::batch::mandate::fmt_day;
use crate::store::now;

/// Largest request accepted. A 100-entry `recurring` file pretty-printed is about 13 KB.
pub const MAX_BYTES: u64 = 64 * 1024;

pub struct Claimed {
    /// The engine's copy in `processing/`.
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    /// Hex SHA-256 of `bytes`, for audit only (D59): repeats are claimed like any request.
    pub sha256: String,
    /// Requests still waiting in `inbox/`.
    pub left: usize,
}

/// `$HOME/spool`.
pub fn default_dir() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("HOME").ok_or_else(|| anyhow!("HOME is not set"))?)
            .join("spool"),
    )
}

/// Requests in `processing/`: a run that crashed or was killed, or a send whose outcome is unknown.
pub fn stuck(spool: &Path) -> Result<Vec<PathBuf>> {
    let dir = spool.join("processing");
    let mut out = Vec::new();
    for e in fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
        out.push(e?.path());
    }
    out.sort();
    Ok(out)
}

/// Claims the oldest `inbox/*.json` (mtime, then name), skipping dot files (half-written).
/// `Ok(None)` when the inbox is empty. A file that fails a check is unlinked and refused.
pub fn claim(spool: &Path) -> Result<Option<Claimed>> {
    let waiting = waiting(spool)?;
    match waiting.first() {
        Some((_, name)) => take(spool, name, waiting.len() - 1).map(Some),
        None => Ok(None),
    }
}

/// Claims `inbox/<id>.json`, the request WinSol named in `review`. `Ok(None)` when it isn't
/// waiting (never submitted, or already claimed). The id comes from the extension, so it is
/// checked before it becomes part of a path.
pub fn claim_named(spool: &Path, id: &str) -> Result<Option<Claimed>> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        bail!("request id {id:?} is not 1-64 letters, digits, '_' or '-'");
    }
    let name = format!("{id}.json");
    let waiting = waiting(spool)?;
    if !waiting.iter().any(|(_, n)| *n == name) {
        return Ok(None);
    }
    take(spool, &name, waiting.len() - 1).map(Some)
}

/// `inbox/*.json` oldest first (mtime, then name), skipping dot files (half-written).
fn waiting(spool: &Path) -> Result<Vec<(i64, String)>> {
    let inbox = spool.join("inbox");
    let mut waiting = Vec::new();
    for e in fs::read_dir(&inbox).with_context(|| format!("reading {}", inbox.display()))? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !name.ends_with(".json") {
            continue;
        }
        let mtime = e.metadata()?.mtime(); // DirEntry::metadata doesn't follow symlinks.
        waiting.push((mtime, name));
    }
    waiting.sort();
    Ok(waiting)
}

/// Copies `inbox/<name>` into `processing/` and unlinks it; `left` is what stays waiting.
fn take(spool: &Path, name: &str, left: usize) -> Result<Claimed> {
    let src = spool.join("inbox").join(name);
    let read = read_checked(&src);
    // Unlink whatever happened: a refused entry would otherwise block the queue. The engine
    // owns `inbox/`, so the sticky bit lets it remove the pipeline's files.
    fs::remove_file(&src).with_context(|| format!("removing {}", src.display()))?;
    let bytes = read.with_context(|| format!("refused {name}; it was removed from the inbox"))?;

    let sha256: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let path = write_copy(&spool.join("processing"), &stamp(&sha256), &bytes)?;
    Ok(Claimed {
        path,
        bytes,
        sha256,
        left,
    })
}

/// Moves a claimed copy into `done/` or `rejected/`; returns the new path.
pub fn finish(claimed: &Path, folder: &str) -> Result<PathBuf> {
    let name = claimed
        .file_name()
        .ok_or_else(|| anyhow!("bad claim path"))?;
    let spool = claimed
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| anyhow!("bad claim path"))?;
    let to = spool.join(folder).join(name);
    fs::rename(claimed, &to).with_context(|| format!("moving the request to {}", to.display()))?;
    Ok(to)
}

/// One read of a regular, singly linked file of at most `MAX_BYTES`. `O_NOFOLLOW` refuses a
/// symlink; `O_NONBLOCK` keeps a FIFO from hanging the open; `nlink == 1` refuses a hard link
/// the pipeline could still write through. The checks use `fstat` on the open descriptor.
fn read_checked(path: &Path) -> Result<Vec<u8>> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .context("not a regular file (symlink?)")?;
    let m = f.metadata()?;
    if !m.file_type().is_file() {
        bail!("not a regular file");
    }
    if m.nlink() != 1 {
        bail!("has {} hard links; must have 1", m.nlink());
    }
    if m.len() > MAX_BYTES {
        bail!("{} bytes, over the {MAX_BYTES}-byte limit", m.len());
    }
    let mut bytes = Vec::new();
    f.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        bail!("grew past the {MAX_BYTES}-byte limit while being read");
    }
    Ok(bytes)
}

/// `<utc-time>-<sha256[..16]>`, e.g. `2026-11-09T143005Z-3f2a...`.
fn stamp(sha256: &str) -> String {
    let t = now();
    let s = t % 86_400;
    format!(
        "{}T{:02}{:02}{:02}Z-{}",
        fmt_day((t / 86_400) as i64),
        s / 3600,
        s / 60 % 60,
        s % 60,
        &sha256[..16]
    )
}

/// 0600, created new (a second identical request in the same second gets `-2`), fsynced.
fn write_copy(dir: &Path, stem: &str, bytes: &[u8]) -> Result<PathBuf> {
    for n in 1.. {
        let path = match n {
            1 => dir.join(format!("{stem}.json")),
            _ => dir.join(format!("{stem}-{n}.json")),
        };
        let mut f = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("writing {}", path.display())),
        };
        f.write_all(bytes)?;
        f.sync_all()?;
        return Ok(path);
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn spool(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pe-spool-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for d in ["inbox", "processing", "done", "rejected"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        dir
    }

    fn set_mtime(path: &Path, secs: i64) {
        let f = fs::File::options().write(true).open(path).unwrap();
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs as u64);
        f.set_modified(t).unwrap();
    }

    #[test]
    fn claims_oldest_copy_is_private_and_inbox_entry_gone() {
        let s = spool("oldest");
        let inbox = s.join("inbox");
        fs::write(inbox.join("b.json"), "second").unwrap();
        fs::write(inbox.join("a.json"), "first").unwrap();
        fs::write(inbox.join(".c.tmp"), "half-written").unwrap();
        set_mtime(&inbox.join("b.json"), 1000);
        set_mtime(&inbox.join("a.json"), 2000);

        let c = claim(&s).unwrap().unwrap();
        assert_eq!(c.bytes, b"second");
        assert_eq!(c.left, 1);
        assert_eq!(c.sha256.len(), 64);
        assert!(!inbox.join("b.json").exists());
        assert_eq!(
            fs::metadata(&c.path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read(&c.path).unwrap(), b"second");
        assert_eq!(stuck(&s).unwrap(), vec![c.path.clone()]);

        let done = finish(&c.path, "done").unwrap();
        assert_eq!(done.parent().unwrap(), s.join("done"));
        assert!(stuck(&s).unwrap().is_empty());

        assert_eq!(claim(&s).unwrap().unwrap().bytes, b"first");
        assert!(claim(&s).unwrap().is_none(), "dot files are never claimed");
        let _ = fs::remove_dir_all(&s);
    }

    #[test]
    fn claims_by_name_and_never_outside_the_inbox() {
        let s = spool("named");
        let inbox = s.join("inbox");
        fs::write(inbox.join("r-1.json"), "one").unwrap();
        fs::write(inbox.join("r-2.json"), "two").unwrap();
        fs::write(s.join("secret.json"), "outside").unwrap();

        let c = claim_named(&s, "r-2").unwrap().unwrap();
        assert_eq!((c.bytes.as_slice(), c.left), (&b"two"[..], 1));
        assert!(claim_named(&s, "r-2").unwrap().is_none(), "claimed once");
        assert!(claim_named(&s, "nope").unwrap().is_none());
        for bad in ["", "../secret", "a/b", ".r-1", &"x".repeat(65)] {
            assert!(claim_named(&s, bad).is_err(), "{bad:?} must be refused");
        }
        assert!(s.join("secret.json").exists());
        assert!(inbox.join("r-1.json").exists());
        let _ = fs::remove_dir_all(&s);
    }

    #[test]
    fn refuses_symlink_fifo_hard_link_and_oversize() {
        let s = spool("refuse");
        let inbox = s.join("inbox");
        let outside = s.join("outside.json");
        fs::write(&outside, "{}").unwrap();

        std::os::unix::fs::symlink(&outside, inbox.join("link.json")).unwrap();
        assert!(claim(&s).is_err());

        let fifo = std::ffi::CString::new(inbox.join("fifo.json").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0);
        assert!(claim(&s).is_err(), "a FIFO is refused without hanging");

        fs::hard_link(&outside, inbox.join("hard.json")).unwrap();
        assert!(claim(&s).is_err());

        fs::write(inbox.join("big.json"), vec![b' '; MAX_BYTES as usize + 1]).unwrap();
        assert!(claim(&s).is_err());

        fs::write(inbox.join("max.json"), vec![b' '; MAX_BYTES as usize]).unwrap();
        assert_eq!(claim(&s).unwrap().unwrap().bytes.len(), MAX_BYTES as usize);

        // Refused entries were removed, nothing was copied for them, and the target is intact.
        assert!(claim(&s).unwrap().is_none());
        assert_eq!(stuck(&s).unwrap().len(), 1);
        assert_eq!(fs::read(&outside).unwrap(), b"{}");
        let _ = fs::remove_dir_all(&s);
    }
}
