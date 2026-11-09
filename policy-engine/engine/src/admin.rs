//! f010201. `payer`, `payee` and `password` subcommands.
//! Anything that loosens policy (raise/remove a cap, remove a capped payee) needs the password.

use std::io::IsTerminal;
use std::path::Path;

use alloy_primitives::U256;
use anyhow::{Result, bail};
use clap::Subcommand;

use crate::input::{self, fmt_eth};
use crate::storage;
use crate::store::{Payee, Payer, Store};
use crate::{password, prompt};

#[derive(Subcommand)]
pub enum PayerCmd {
    /// Link a wallet name to an address and a Foundry keystore account
    Add {
        name: String,
        address: String,
        /// Keystore account name in ~/.foundry/keystores
        account: String,
    },
    List,
}

#[derive(Subcommand)]
pub enum PayeeCmd {
    Add {
        name: String,
        address: String,
        /// Per-transaction cap in ETH
        #[arg(long)]
        tx_cap: Option<String>,
        /// Rolling 7-day cap in ETH
        #[arg(long)]
        weekly_cap: Option<String>,
    },
    List,
    /// Asks for the per-tx and weekly caps in turn (Enter keeps each). Raising or removing needs the password.
    SetCap {
        name: String,
    },
    /// Needs the password if the payee has a cap
    Remove {
        name: String,
    },
}

#[derive(Subcommand)]
pub enum PasswordCmd {
    Set,
    Change,
}

/// Tags are chosen by the user before a transaction; the engine never invents one.
#[derive(Subcommand)]
pub enum TagCmd {
    /// Add a tag that can be picked with `run --tag`
    Add {
        name: String,
    },
    List,
    /// Hide a tag without deleting its history
    Remove {
        name: String,
    },
}

/// Saves a payee; creates the policy password first if this is the first cap.
pub fn save_new_payee(store: &mut Store, payee: Payee) -> Result<()> {
    let has_cap = payee.tx_cap_wei.is_some() || payee.weekly_cap_wei.is_some();
    store.data.add_payee(payee)?;
    if has_cap && store.data.password_hash.is_none() {
        password::create(store)?;
    }
    store.save()
}

fn optional_eth(s: Option<String>) -> Result<Option<U256>> {
    s.map(|s| input::eth(&s)).transpose()
}

/// `None` = leave unchanged, `Some(None)` = remove, `Some(Some(x))` = set.
pub(crate) fn cap_change(s: Option<String>) -> Result<Option<Option<U256>>> {
    Ok(match s {
        None => None,
        Some(s) if s.trim().eq_ignore_ascii_case("none") => Some(None),
        Some(s) => Some(Some(input::eth(&s)?)),
    })
}

pub fn loosens(old: Option<U256>, new: Option<U256>) -> bool {
    match (old, new) {
        (Some(_), None) => true,
        (Some(o), Some(n)) => n > o,
        (None, _) => false,
    }
}

fn cap(c: Option<U256>) -> String {
    c.map_or_else(|| "-".into(), |w| format!("{} ETH", fmt_eth(w)))
}

pub fn payer(cmd: PayerCmd, path: &Path) -> Result<()> {
    let mut store = Store::open(path)?;
    match cmd {
        PayerCmd::Add {
            name,
            address,
            account,
        } => {
            let name = input::name(&name)?;
            let address = input::address(&address)?;
            // Account is passed to `cast --account`: keep it a plain file name.
            if account.is_empty()
                || !account
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                || account.starts_with('.')
            {
                bail!("keystore account must be a plain name like `savings` (a-z, 0-9, . _ -)");
            }
            if let Some(p) = store
                .data
                .payers
                .iter()
                .find(|p| p.name == name || p.address == address)
            {
                bail!("already saved: \"{}\" = {}", p.name, p.address);
            }
            store.data.payers.push(Payer {
                name: name.clone(),
                address,
                account,
            });
            store.save()?;
            println!("Saved wallet \"{name}\" = {address}");
        }
        PayerCmd::List => {
            for p in &store.data.payers {
                println!("{:<16} {}  keystore: {}", p.name, p.address, p.account);
            }
        }
    }
    Ok(())
}

pub fn payee(cmd: PayeeCmd, path: &Path) -> Result<()> {
    let mut store = Store::open(path)?;
    match cmd {
        PayeeCmd::Add {
            name,
            address,
            tx_cap,
            weekly_cap,
        } => {
            let payee = Payee {
                name: input::name(&name)?,
                address: input::address(&address)?,
                tx_cap_wei: optional_eth(tx_cap)?,
                weekly_cap_wei: optional_eth(weekly_cap)?,
            };
            let saved = format!("Saved payee \"{}\" = {}", payee.name, payee.address);
            save_new_payee(&mut store, payee)?;
            println!("{saved}");
        }
        PayeeCmd::List => {
            println!(
                "{:<16} {:<42}  {:>14}  {:>14}",
                "name", "address", "per-tx cap", "weekly cap"
            );
            for p in &store.data.payees {
                println!(
                    "{:<16} {}  {:>14}  {:>14}",
                    p.name,
                    p.address,
                    cap(p.tx_cap_wei),
                    cap(p.weekly_cap_wei)
                );
            }
        }
        PayeeCmd::SetCap { name } => {
            let name = input::name(&name)?;
            let Some(i) = store.data.payees.iter().position(|p| p.name == name) else {
                bail!("no payee called \"{name}\"");
            };
            if !std::io::stdin().is_terminal() {
                bail!("`payee set-cap` asks for both caps, so it needs an interactive terminal");
            }
            let old = store.data.payees[i].clone();
            let tx_change = cap_change(prompt::ask_cap_update(
                "Per-transaction cap",
                old.tx_cap_wei,
            )?)?;
            let weekly_change = cap_change(prompt::ask_cap_update(
                "Weekly cap (rolling 7 days)",
                old.weekly_cap_wei,
            )?)?;
            if tx_change.is_none() && weekly_change.is_none() {
                println!("Nothing changed.");
                return Ok(());
            }
            let new_tx = tx_change.unwrap_or(old.tx_cap_wei);
            let new_weekly = weekly_change.unwrap_or(old.weekly_cap_wei);
            if loosens(old.tx_cap_wei, new_tx) || loosens(old.weekly_cap_wei, new_weekly) {
                eprintln!("This loosens a cap, so it needs the policy password.");
                password::check(&store)?;
            } else if (new_tx.is_some() || new_weekly.is_some())
                && store.data.password_hash.is_none()
            {
                password::create(&mut store)?;
            }
            let p = &mut store.data.payees[i];
            p.tx_cap_wei = new_tx;
            p.weekly_cap_wei = new_weekly;
            println!(
                "\"{name}\": per-tx cap {}, weekly cap {}",
                cap(new_tx),
                cap(new_weekly)
            );
            store.save()?;
        }
        PayeeCmd::Remove { name } => {
            let name = input::name(&name)?;
            let Some(i) = store.data.payees.iter().position(|p| p.name == name) else {
                bail!("no payee called \"{name}\"");
            };
            let p = &store.data.payees[i];
            if p.tx_cap_wei.is_some() || p.weekly_cap_wei.is_some() {
                eprintln!("\"{name}\" has a cap, so removing it needs the policy password.");
                password::check(&store)?;
            }
            store.data.payees.remove(i);
            store.save()?;
            println!("Removed \"{name}\".");
        }
    }
    Ok(())
}

pub fn password(cmd: PasswordCmd, path: &Path) -> Result<()> {
    let mut store = Store::open(path)?;
    match cmd {
        PasswordCmd::Set => {
            if store.data.password_hash.is_some() {
                bail!("a policy password is already set; use `password change`");
            }
        }
        PasswordCmd::Change => password::check(&store)?,
    }
    password::create(&mut store)?;
    store.save()?;
    println!("Policy password saved.");
    Ok(())
}

pub fn tag(cmd: TagCmd, db: &Path) -> Result<()> {
    match cmd {
        TagCmd::Add { name } => {
            let mut writer = storage::Writer::open(db)?;
            let tag = writer.add_tag(&name)?;
            println!("Saved tag \"{tag}\".");
        }
        TagCmd::List => {
            if !db.exists() {
                println!("No tags yet.");
                return Ok(());
            }
            let reader = storage::Reader::open(db)?;
            let tags = reader.list_tags()?;
            if tags.is_empty() {
                println!("No tags yet.");
                return Ok(());
            }
            println!("{:<20} {:>6}  status", "tag", "used");
            for t in tags {
                println!(
                    "{:<20} {:>6}  {}",
                    t.tag_id,
                    t.tx_count,
                    if t.is_active { "active" } else { "hidden" }
                );
            }
        }
        TagCmd::Remove { name } => {
            let mut writer = storage::Writer::open(db)?;
            let tag = writer.set_tag_active(&name, false)?;
            println!("Hid tag \"{tag}\". Past transactions keep it.");
        }
    }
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
