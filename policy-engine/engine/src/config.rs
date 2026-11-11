//! f03_cli_test. Applies a `config` request after the user approves it (D70).
//!
//! The changes are applied to a copy of the store first, so one that can't apply rejects
//! the whole request before anything is shown. Adding a payee, loosening a cap and removing
//! a capped payee need the policy password (D68). The screen shows only parsed names
//! (`input::name`) and checksummed addresses.

use std::io::IsTerminal;
use std::path::Path;

use alloy_primitives::U256;
use anyhow::{Result, anyhow, bail};
use dialoguer::Confirm;

use crate::admin::loosens;
use crate::input::fmt_eth;
use crate::store::{Data, Payee, Store};
use crate::types::{ConfigChange, ConfigRequest};
use crate::{password, storage};

fn cap(c: Option<U256>) -> String {
    c.map_or_else(|| "none".into(), |w| format!("{} ETH", fmt_eth(w)))
}

/// One screen line per change and whether it needs the policy password.
type Lines = Vec<(String, bool)>;

/// The store after every change, its screen lines, and the tags to add to the history.
pub fn preview(data: &Data, req: &ConfigRequest) -> Result<(Data, Lines, Vec<String>)> {
    let mut new = data.clone();
    let mut lines = Vec::new();
    let mut tags = Vec::new();
    for c in &req.changes {
        lines.push(match c {
            ConfigChange::PayeeAdd {
                name,
                address,
                tx_cap_wei,
                weekly_cap_wei,
            } => {
                new.add_payee(Payee {
                    name: name.clone(),
                    address: *address,
                    tx_cap_wei: *tx_cap_wei,
                    weekly_cap_wei: *weekly_cap_wei,
                })?;
                (
                    format!(
                        "Add payee \"{name}\" = {address}, per-tx cap {}, weekly cap {}",
                        cap(*tx_cap_wei),
                        cap(*weekly_cap_wei)
                    ),
                    true,
                )
            }
            ConfigChange::PayeeSetCap {
                name,
                tx_cap_wei,
                weekly_cap_wei,
            } => {
                let p = (new.payees.iter_mut())
                    .find(|p| &p.name == name)
                    .ok_or_else(|| anyhow!("no payee called \"{name}\""))?;
                let (old_tx, old_weekly) = (p.tx_cap_wei, p.weekly_cap_wei);
                p.tx_cap_wei = tx_cap_wei.unwrap_or(old_tx);
                p.weekly_cap_wei = weekly_cap_wei.unwrap_or(old_weekly);
                (
                    format!(
                        "\"{name}\": per-tx cap {} -> {}, weekly cap {} -> {}",
                        cap(old_tx),
                        cap(p.tx_cap_wei),
                        cap(old_weekly),
                        cap(p.weekly_cap_wei)
                    ),
                    loosens(old_tx, p.tx_cap_wei) || loosens(old_weekly, p.weekly_cap_wei),
                )
            }
            ConfigChange::PayeeRemove { name } => {
                let i = (new.payees.iter())
                    .position(|p| &p.name == name)
                    .ok_or_else(|| anyhow!("no payee called \"{name}\""))?;
                let p = new.payees.remove(i);
                let capped = p.tx_cap_wei.is_some() || p.weekly_cap_wei.is_some();
                (format!("Remove payee \"{name}\" ({})", p.address), capped)
            }
            ConfigChange::TagAdd { name } => {
                tags.push(name.clone());
                (format!("Add tag \"{name}\""), false)
            }
        });
    }
    new.validate()?;
    Ok((new, lines, tags))
}

/// Shows the changes, asks for approval (and the password when needed), then saves.
/// Ok(true) only when the changes were applied.
pub fn run(req: &ConfigRequest, store: &mut Store, db_path: &Path) -> Result<bool> {
    let (mut new, lines, tags) = preview(&store.data, req)?;
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("approving a config change needs an interactive terminal; nothing changed");
    }
    println!("\nThe pipeline proposes these changes. Nothing changes until you approve.\n");
    for (i, (text, pw)) in lines.iter().enumerate() {
        let note = if *pw { "  [needs policy password]" } else { "" };
        println!("  {}. {text}{note}", i + 1);
    }
    println!();
    let ok = Confirm::new()
        .with_prompt("Apply these changes? [y] apply / [n] cancel")
        .default(false)
        .interact()?;
    if !ok {
        println!("Cancelled. Nothing changed.");
        return Ok(false);
    }
    if lines.iter().any(|(_, pw)| *pw) {
        match store.data.password_hash {
            Some(_) => password::check(store)?,
            None => password::create(store)?,
        }
        new.password_hash = store.data.password_hash.clone();
    }
    store.data = new;
    store.save()?;
    if !tags.is_empty() {
        let mut history = storage::Writer::open(db_path)?;
        for t in &tags {
            history.add_tag(t)?;
        }
    }
    println!("Applied {} change(s).", lines.len());
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::Address;

    fn data() -> Data {
        let mut d = Data::default();
        d.add_payee(Payee {
            name: "bob".into(),
            address: Address::repeat_byte(2),
            tx_cap_wei: Some(U256::from(10u64)),
            weekly_cap_wei: None,
        })
        .unwrap();
        d
    }

    fn req(changes: Vec<ConfigChange>) -> ConfigRequest {
        ConfigRequest { changes }
    }

    #[test]
    fn what_needs_the_password() {
        let d = data();
        let set = |tx| ConfigChange::PayeeSetCap {
            name: "bob".into(),
            tx_cap_wei: Some(tx),
            weekly_cap_wei: None,
        };
        let cases = [
            (
                ConfigChange::PayeeAdd {
                    name: "vinay".into(),
                    address: Address::repeat_byte(3),
                    tx_cap_wei: None,
                    weekly_cap_wei: None,
                },
                true,
            ),
            (set(Some(U256::from(20u64))), true), // raise
            (set(None), true),                    // remove the cap
            (set(Some(U256::from(5u64))), false), // lower
            (ConfigChange::PayeeRemove { name: "bob".into() }, true),
            (
                ConfigChange::TagAdd {
                    name: "rent".into(),
                },
                false,
            ),
        ];
        for (c, pw) in cases {
            let (_, lines, _) = preview(&d, &req(vec![c.clone()])).unwrap();
            assert_eq!(lines[0].1, pw, "{c:?}");
        }
    }

    #[test]
    fn preview_changes_a_copy_and_refuses_what_cannot_apply() {
        let d = data();
        let (new, _, tags) = preview(
            &d,
            &req(vec![
                ConfigChange::PayeeRemove { name: "bob".into() },
                ConfigChange::TagAdd {
                    name: "rent".into(),
                },
            ]),
        )
        .unwrap();
        assert!(new.payees.is_empty());
        assert_eq!(d.payees.len(), 1, "the original is untouched");
        assert_eq!(tags, ["rent"]);

        for c in [
            ConfigChange::PayeeRemove {
                name: "nobody".into(),
            },
            ConfigChange::PayeeAdd {
                name: "bob2".into(),
                address: Address::repeat_byte(2), // bob's address
                tx_cap_wei: None,
                weekly_cap_wei: None,
            },
        ] {
            assert!(preview(&d, &req(vec![c])).is_err());
        }
    }
}
