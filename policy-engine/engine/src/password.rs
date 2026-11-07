//! f010201. Policy password: Argon2id PHC hash in the store, typed only at a terminal.
//! No flag, env var or pipe path exists, so the pipeline and scripts can't supply it.

use std::io::IsTerminal;

use anyhow::{Result, anyhow, bail};
use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};
use dialoguer::{Password, Select};
use zeroize::Zeroizing;

use crate::store::Store;

const TRIES: u32 = 3;

pub fn hash(password: &str) -> Result<String> {
    Ok(Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|e| anyhow!("hashing password: {e}"))?
        .to_string())
}

pub fn verify(phc: &str, password: &str) -> bool {
    PasswordHash::new(phc).is_ok_and(|h| {
        Argon2::default()
            .verify_password(password.as_bytes(), &h)
            .is_ok()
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
        if p.chars().count() >= 8 {
            break p;
        }
        eprintln!("Use at least 8 characters.");
    };
    store.data.password_hash = Some(hash(&password)?);
    Ok(())
}

/// Up to 3 tries. True only for the right password.
fn prompt_and_verify(phc: &str) -> Result<bool> {
    require_terminal()?;
    for attempt in 1..=TRIES {
        if verify(phc, &ask("Policy password")?) {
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
    if !prompt_and_verify(phc)? {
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
    Ok(choice == 0 && prompt_and_verify(phc)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_and_verify() {
        let phc = hash("correct horse").unwrap();
        assert!(phc.starts_with("$argon2id$"));
        assert!(!phc.contains("correct horse"));
        assert!(verify(&phc, "correct horse"));
        assert!(!verify(&phc, "correct hors"));
        assert!(!verify("not a phc string", "correct horse"));
        assert_ne!(phc, hash("correct horse").unwrap(), "salt must be random");
    }
}
