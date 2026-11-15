//! f010201. Policy password: an Argon2id hash in the store, typed only at a terminal or on
//! the daemon's prompt. No flag, env var or pipe path exists, so scripts can't supply it.
//!
//! The hash is peppered (D104): Argon2id's secret input is 32 random bytes in `pepper`, a
//! 0600 file next to the store, so a copy of `store.json` alone can't be guessed against
//! offline, even for a 4-character password. A peppered hash is stored as `pepper1:<PHC>`;
//! a bare PHC string is a hash from before D104, still accepted and replaced with a
//! peppered one the next time the daemon checks it ([`Verified::Legacy`]).

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};
use argon2::{Algorithm, Argon2, Params, Version};
use dialoguer::{Password, Select};
use zeroize::Zeroizing;

use crate::store::Store;

const TRIES: u32 = 3;
/// The shortest policy password (D104). Short on purpose: the backoff (`daemon::tries`) holds
/// online guessing to about 100 a day, and the pepper stops offline guessing.
pub const MIN_LEN: usize = engine_proto::MIN_POLICY_PASSWORD;
const PEPPERED: &str = "pepper1:";
const PEPPER_LEN: usize = 32;

/// What a typed password matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verified {
    /// The right password, peppered hash.
    Right,
    /// The right password, but the hash is from before the pepper: hash it again.
    Legacy,
    Wrong,
}

impl Verified {
    pub fn ok(self) -> bool {
        self != Verified::Wrong
    }
}

/// `pepper`, next to the store.
pub fn pepper_path(store_path: &Path) -> PathBuf {
    store_path.with_file_name("pepper")
}

fn read_pepper(store_path: &Path) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let path = pepper_path(store_path);
    match std::fs::read(&path) {
        Ok(b) if b.len() == PEPPER_LEN => Ok(Some(Zeroizing::new(b))),
        Ok(_) => bail!("{} is damaged (not {PEPPER_LEN} bytes)", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// The pepper, made on first use (0600). It is written whole under a temporary name and then
/// hard-linked into place: a crash never leaves a short pepper, and a second writer's link
/// fails instead of replacing the first one's, so it reads that one.
fn pepper(store_path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    if let Some(p) = read_pepper(store_path)? {
        return Ok(p);
    }
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path = pepper_path(store_path);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let bytes = crate::daemon::sign::random(PEPPER_LEN)?;
    let tag = alloy_primitives::hex::encode(&*crate::daemon::sign::random(8)?);
    let tmp = path.with_file_name(format!("pepper.{tag}.tmp"));
    let linked = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(&bytes).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::hard_link(&tmp, &path));
    let _ = std::fs::remove_file(&tmp);
    match linked {
        Ok(()) => Ok(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => read_pepper(store_path)?
            .ok_or_else(|| anyhow!("{} disappeared while it was made", path.display())),
        Err(e) => Err(e).with_context(|| format!("creating {}", path.display())),
    }
}

fn argon(pepper: &[u8]) -> Result<Argon2<'_>> {
    Argon2::new_with_secret(
        pepper,
        Algorithm::Argon2id,
        Version::V0x13,
        Params::default(),
    )
    .map_err(|e| anyhow!("argon2: {e}"))
}

/// A peppered hash of `password`, creating the pepper if this is the first.
pub fn hash(store_path: &Path, password: &str) -> Result<String> {
    let pepper = pepper(store_path)?;
    let phc = argon(&pepper)?
        .hash_password(password.as_bytes())
        .map_err(|e| anyhow!("hashing password: {e}"))?;
    Ok(format!("{PEPPERED}{phc}"))
}

/// Checks `password` against the stored hash. Never creates a pepper. A peppered hash whose
/// pepper is missing, damaged or unreadable is an error, not a wrong guess, so typing the
/// right password then never counts toward the backoff. Without its pepper the password
/// can't be checked at all, like a forgotten one (INADEQUACIES #5).
pub fn verify(store_path: &Path, stored: &str, password: &str) -> Result<Verified> {
    let matches = |phc: &str, a: &Argon2| {
        PasswordHash::new(phc).is_ok_and(|h| a.verify_password(password.as_bytes(), &h).is_ok())
    };
    Ok(match stored.strip_prefix(PEPPERED) {
        Some(phc) => {
            let pepper = read_pepper(store_path)?.ok_or_else(|| {
                anyhow!(
                    "{} is missing, so the policy password can't be checked",
                    pepper_path(store_path).display()
                )
            })?;
            if matches(phc, &argon(&pepper)?) {
                Verified::Right
            } else {
                Verified::Wrong
            }
        }
        None if matches(stored, &Argon2::default()) => Verified::Legacy,
        None => Verified::Wrong,
    })
}

fn require_terminal() -> Result<()> {
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        bail!("the policy password can only be typed at an interactive terminal");
    }
    Ok(())
}

fn ask(prompt: &str) -> Result<Zeroizing<String>> {
    Ok(Zeroizing::new(
        Password::new().with_prompt(prompt).interact()?,
    ))
}

/// Sets a new password (asks twice). Caller saves the store.
pub fn create(store: &mut Store) -> Result<()> {
    require_terminal()?;
    eprintln!("Choose a policy password. It is needed to go over a cap or loosen one later.");
    let password = loop {
        let p = Zeroizing::new(
            Password::new()
                .with_prompt("New policy password")
                .with_confirmation("Repeat it", "They didn't match, try again")
                .interact()?,
        );
        if p.chars().count() >= MIN_LEN {
            break p;
        }
        eprintln!("Use at least {MIN_LEN} characters.");
    };
    store.data.password_hash = Some(hash(store.path(), &password)?);
    Ok(())
}

/// Up to 3 tries. True only for the right password. A hash from before the pepper is
/// accepted here and upgraded by the daemon at its next check.
fn prompt_and_verify(store_path: &Path, phc: &str) -> Result<bool> {
    require_terminal()?;
    for attempt in 1..=TRIES {
        if verify(store_path, phc, &ask("Policy password")?)?.ok() {
            return Ok(true);
        }
        eprintln!("Wrong password ({attempt}/{TRIES}).");
    }
    Ok(false)
}

/// For changes that loosen policy (raise/remove a cap, remove a capped payee, change password).
pub fn check(store: &Store) -> Result<()> {
    let phc = store
        .data
        .password_hash
        .as_deref()
        .ok_or_else(|| anyhow!("no policy password is set, so this change isn't allowed"))?;
    if !prompt_and_verify(store.path(), phc)? {
        bail!("wrong policy password");
    }
    Ok(())
}

/// Over-cap menu: [Enter policy password] / [Cancel transaction]. True only on a correct password.
pub fn authorize_override(store: &Store) -> Result<bool> {
    let Some(phc) = store.data.password_hash.as_deref() else {
        eprintln!("No policy password is set, so the cap can't be overridden.");
        return Ok(false);
    };
    require_terminal()?;
    let choice = Select::new()
        .with_prompt("Go over the cap?")
        .items(["Enter policy password", "Cancel transaction"])
        .default(1)
        .interact()?;
    Ok(choice == 0 && prompt_and_verify(store.path(), phc)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pe-password-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("store.json")
    }

    #[test]
    fn hash_and_verify() {
        let store = store_path("hash");
        let phc = hash(&store, "1234").unwrap();
        assert!(phc.starts_with("pepper1:$argon2id$"));
        assert!(!phc.contains("1234"));
        assert_eq!(verify(&store, &phc, "1234").unwrap(), Verified::Right);
        assert_eq!(verify(&store, &phc, "1235").unwrap(), Verified::Wrong);
        assert_eq!(
            verify(&store, "not a phc string", "1234").unwrap(),
            Verified::Wrong
        );
        assert_eq!(
            verify(&store, "pepper1:junk", "1234").unwrap(),
            Verified::Wrong
        );
        assert_ne!(phc, hash(&store, "1234").unwrap(), "salt must be random");

        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(pepper_path(&store)).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(meta.len(), PEPPER_LEN as u64);
        // The temporary file the pepper was written to is gone.
        let dir = std::fs::read_dir(store.parent().unwrap()).unwrap();
        assert!(
            dir.flatten()
                .all(|e| !e.file_name().to_string_lossy().ends_with(".tmp"))
        );
    }

    #[test]
    fn the_hash_is_useless_without_its_pepper() {
        let store = store_path("pepper");
        let phc = hash(&store, "abcd").unwrap();
        // Same password and salt, no secret: what someone holding only store.json computes.
        let bare = phc.strip_prefix(PEPPERED).unwrap();
        assert!(
            PasswordHash::new(bare)
                .is_ok_and(|h| Argon2::default().verify_password(b"abcd", &h).is_err()),
            "the PHC must not verify without the pepper"
        );
        // Another store's pepper doesn't match.
        let other = store_path("pepper-other");
        hash(&other, "x").unwrap();
        let own = std::fs::read(pepper_path(&store)).unwrap();
        std::fs::copy(pepper_path(&other), pepper_path(&store)).unwrap();
        assert_eq!(verify(&store, &phc, "abcd").unwrap(), Verified::Wrong);
        std::fs::write(pepper_path(&store), own).unwrap();
        assert_eq!(verify(&store, &phc, "abcd").unwrap(), Verified::Right);
        // A damaged or missing pepper is an error, never a wrong guess, and is never made here.
        std::fs::write(pepper_path(&store), b"short").unwrap();
        assert!(verify(&store, &phc, "abcd").is_err());
        std::fs::remove_file(pepper_path(&store)).unwrap();
        assert!(verify(&store, &phc, "abcd").is_err());
        assert!(
            !pepper_path(&store).exists(),
            "verify never creates a pepper"
        );
    }

    #[test]
    fn a_hash_from_before_the_pepper_still_works() {
        let store = store_path("legacy");
        let legacy = Argon2::default()
            .hash_password(b"correct horse")
            .unwrap()
            .to_string();
        assert_eq!(
            verify(&store, &legacy, "correct horse").unwrap(),
            Verified::Legacy
        );
        assert_eq!(verify(&store, &legacy, "wrong").unwrap(), Verified::Wrong);
        assert!(Verified::Legacy.ok() && !Verified::Wrong.ok());
        assert!(!pepper_path(&store).exists());
    }
}
