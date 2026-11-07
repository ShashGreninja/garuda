//! f010201. Policy password: Argon2id hash, terminal-only entry.

use anyhow::Result;

use crate::store::Store;

/// Prompts for the policy password (max 3 tries). True only on a correct password.
pub fn authorize_override(_store: &Store) -> Result<bool> {
    todo!("f010201")
}
