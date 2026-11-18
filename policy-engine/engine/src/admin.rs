//! f010201. The `password set` and `access-mode` subcommands, and cap helpers the daemon uses.
//! Payers, payees, caps, tags and pending payments are managed over the socket (`daemon`).
//! Anything that loosens policy or adds trust needs the password (D69).

use std::path::Path;

use alloy_primitives::U256;
use anyhow::{Result, bail};
use clap::Subcommand;

use crate::input;
use crate::password;
use crate::store::{AccessMode, Store};

#[derive(Subcommand)]
pub enum PasswordCmd {
    /// Set the first policy password. Changing it needs the current one: `set password` in the wallet
    Set,
}

/// `None` = leave unchanged, `Some(None)` = remove, `Some(Some(x))` = set.
pub(crate) fn cap_change(s: Option<String>) -> Result<Option<Option<U256>>> {
    cap_change_in(s, None)
}

/// `cap_change` in a token's atomic units (`None`: ETH, in wei).
pub(crate) fn cap_change_in(
    s: Option<String>,
    asset: Option<crate::token::Asset>,
) -> Result<Option<Option<U256>>> {
    Ok(match s {
        None => None,
        Some(s) if s.trim().eq_ignore_ascii_case("none") => Some(None),
        Some(s) => Some(Some(match asset {
            Some(a) => input::units(&s, a.decimals, a.symbol)?,
            None => input::eth(&s)?,
        })),
    })
}

pub fn loosens(old: Option<U256>, new: Option<U256>) -> bool {
    match (old, new) {
        (Some(_), None) => true,
        (Some(o), Some(n)) => n > o,
        (None, _) => false,
    }
}

pub fn password(cmd: PasswordCmd, path: &Path) -> Result<()> {
    let mut store = Store::open(path)?;
    match cmd {
        PasswordCmd::Set => {
            if store.data.password_hash.is_some() {
                bail!("a policy password is already set; change it in the wallet: set password");
            }
        }
    }
    password::create(&mut store)?;
    store.save()?;
    println!("Policy password saved.");
    Ok(())
}

/// No policy password: only the engine user or root can run this against the engine's store.
pub fn access_mode(mode: AccessMode, path: &Path) -> Result<()> {
    let mut store = Store::open(path)?;
    store.data.access_mode = mode;
    store.save()?;
    println!("Access mode: {}.", format!("{mode:?}").to_lowercase());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_counts_as_loosening() {
        let w = |n: u64| Some(U256::from(n));
        assert!(loosens(w(5), None), "removing a cap");
        assert!(loosens(w(5), w(6)), "raising a cap");
        assert!(!loosens(w(5), w(5)));
        assert!(!loosens(w(5), w(4)), "lowering");
        assert!(!loosens(None, w(4)), "adding a first cap");
        assert!(!loosens(None, None));
    }
}
