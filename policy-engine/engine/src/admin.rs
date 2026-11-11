//! f010201. `payer`, `payee` and `password` subcommands.
//! Anything that loosens policy or adds trust (add a payee, raise/remove a cap, remove a capped
//! payee, turn on pipeline reads) needs the password (D69).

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

/// Saves a payee. A saved payee looks trusted on the approval screen, so this needs the
/// policy password, or creates it if none is set yet (D69).
pub fn save_new_payee(store: &mut Store, payee: Payee) -> Result<()> {
    store.data.add_payee(payee)?;
    match store.data.password_hash {
        Some(_) => password::check(store)?,
        None => password::create(store)?,
    }
    store.save()
}

/// Whether `query` answers the pipeline. Stays as set until changed (D70).
#[derive(Subcommand)]
pub enum PipelineCmd {
    /// Let `query` answer (needs the policy password)
    Allow,
    /// Stop `query` answering
    Deny,
    /// Show whether `query` answers
    Status,
}

pub fn pipeline(cmd: PipelineCmd, path: &Path) -> Result<()> {
    let mut store = Store::open(path)?;
    let on = match cmd {
        PipelineCmd::Status => store.data.pipeline_reads,
        PipelineCmd::Allow => {
            password::check(&store)?;
            true
        }
        PipelineCmd::Deny => false,
    };
    if on != store.data.pipeline_reads {
        store.data.pipeline_reads = on;
        store.save()?;
    }
    println!(
        "Pipeline reads are {}.",
        if on { "on: `query` answers" } else { "off" }
    );
    Ok(())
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
            input::account(&account)?;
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

/// `clear-pending`: settles payments left pending by a failed or abandoned send, so they stop
/// holding the weekly allowance forever. A transaction hash lets the chain decide; without
/// one the user does, and "not paid" needs the policy password (if set) because it frees
/// allowance: marking a sent payment unpaid would let the cap be spent twice.
pub fn clear_pending(network: &str, path: &Path) -> Result<()> {
    use crate::batch::chain::{Chain, Keys};
    use crate::store::{Status, now};
    use crate::types::Receipt;
    use dialoguer::{Input, Select};

    let net = crate::cast::network(network)?;
    let mut store = Store::open(path)?;
    let c = Chain {
        net: &net,
        keys: Keys::User,
    };
    c.check_chain()?;
    let pending: Vec<_> = store
        .data
        .ledger
        .iter()
        .filter(|e| e.status == Status::Pending && e.chain_id == net.chain_id)
        .cloned()
        .collect();
    if pending.is_empty() {
        println!("Nothing is pending on {}.", net.name);
        return Ok(());
    }
    let marked = |paid: bool| Receipt {
        tx_hash: if paid {
            "marked-paid"
        } else {
            "marked-not-paid"
        }
        .into(),
        block: 0,
        gas_used: 0,
        gas_price_wei: None,
        success: paid,
    };
    for e in pending {
        let who = store.data.payee_by_address(e.payee).map_or_else(
            || e.payee.to_string(),
            |p| format!("\"{}\" ({})", p.name, e.payee),
        );
        eprintln!(
            "\nPending #{}: {} ETH to {who}, {} h ago.",
            e.id,
            fmt_eth(e.wei),
            now().saturating_sub(e.timestamp) / 3600
        );
        let mut hash = e.tx_hash.clone();
        loop {
            if let Some(h) = &hash {
                if let Some(r) = c.receipt(h)? {
                    println!(
                        "{} in block {}: {}.",
                        r.tx_hash,
                        r.block,
                        if r.success {
                            "paid"
                        } else {
                            "reverted, not paid"
                        }
                    );
                    store.settle(e.id, &r)?;
                    break;
                }
                eprintln!("No receipt for {h}.");
            }
            eprintln!("Check the wallet's history on a block explorer before answering.");
            let choice = Select::new()
                .with_prompt(format!("Pending #{}", e.id))
                .items([
                    "Leave it pending",
                    "Check a transaction hash",
                    "It was paid",
                    "It was NOT paid (stop counting it toward the weekly cap)",
                ])
                .default(0)
                .interact()?;
            match choice {
                1 => {
                    let h: String = Input::new()
                        .with_prompt("Transaction hash (0x...)")
                        .interact_text()?;
                    hash = Some(h.trim().to_string());
                }
                2 => break store.settle(e.id, &marked(true))?,
                3 => {
                    if store.data.password_hash.is_some() {
                        password::check(&store)?;
                    }
                    break store.settle(e.id, &marked(false))?;
                }
                _ => break,
            }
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
