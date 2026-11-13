//! f03_engine_refactor. Previews a `config` request; the daemon applies it after approval (D71).
//!
//! The changes are applied to a copy of the store first, so one that can't apply rejects
//! the whole request before anything is shown. Adding a payee, loosening a cap and removing
//! a capped payee need the policy password (D69). The screen shows only parsed names
//! (`input::name`) and checksummed addresses.

use alloy_primitives::{Address, U256};
use anyhow::{Result, anyhow};

use crate::admin::loosens;
use crate::input::fmt_eth;
use crate::store::{Data, Payee};
use crate::types::{ConfigChange, ConfigRequest, PayeeRef};

fn cap(c: Option<U256>) -> String {
    c.map_or_else(|| "none".into(), |w| format!("{} ETH", fmt_eth(w)))
}

/// One screen line per change and whether it needs the policy password.
type Lines = Vec<(String, bool)>;

/// A payee address and the tag its payments default to (`None`: unlink).
pub type Link = (Address, Option<String>);

/// What a `config` request would do: the store after every change, one screen line per
/// change, and what it does to the history database (tags added, payee links, tag renames
/// and hidden tags), applied only after the user approves.
#[derive(Debug)]
pub struct Preview {
    pub data: Data,
    pub lines: Lines,
    pub tags: Vec<String>,
    pub links: Vec<Link>,
    /// `(old, new)`, in request order.
    pub renames: Vec<(String, String)>,
    pub hides: Vec<String>,
}

pub fn preview(data: &Data, req: &ConfigRequest) -> Result<Preview> {
    let mut new = data.clone();
    let mut lines = Vec::new();
    let mut tags = Vec::new();
    let mut links = Vec::new();
    let mut renames = Vec::new();
    let mut hides = Vec::new();
    // A name must be saved (after the earlier changes in this request); an address is taken
    // as typed. The line shows both, so the user sees which account the link is for.
    let resolve = |d: &Data, p: &PayeeRef| -> Result<(Address, String)> {
        match p {
            PayeeRef::Address(a) => Ok((*a, a.to_string())),
            PayeeRef::Name(n) => (d.payees.iter())
                .find(|q| &q.name == n)
                .map(|q| (q.address, format!("\"{n}\" ({})", q.address)))
                .ok_or_else(|| anyhow!("no payee called \"{n}\"")),
        }
    };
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
            ConfigChange::TagLink { payee, tag } => {
                let (address, shown) = resolve(&new, payee)?;
                links.push((address, Some(tag.clone())));
                (
                    format!("Tag payments to {shown} \"{tag}\" by default"),
                    false,
                )
            }
            ConfigChange::TagUnlink { payee } => {
                let (address, shown) = resolve(&new, payee)?;
                links.push((address, None));
                (
                    format!("Stop tagging payments to {shown} by default"),
                    false,
                )
            }
            // A saved name looks trusted on the card, so naming one always takes the
            // password, as adding a payee does (D69).
            ConfigChange::PayeeRename { name, new_name } => {
                let p = (new.payees.iter_mut())
                    .find(|p| &p.name == name)
                    .ok_or_else(|| anyhow!("no payee called \"{name}\""))?;
                p.name = new_name.clone();
                let address = p.address;
                (
                    format!("Rename payee \"{name}\" ({address}) to \"{new_name}\""),
                    true,
                )
            }
            ConfigChange::TagRename { name, new_name } => {
                renames.push((name.clone(), new_name.clone()));
                (
                    format!(
                        "Rename tag \"{name}\" to \"{new_name}\": past payments, payee links and recurring payments follow"
                    ),
                    false,
                )
            }
            ConfigChange::TagRemove { name } => {
                hides.push(name.clone());
                (
                    format!("Hide tag \"{name}\" from new payments (past payments keep it)"),
                    false,
                )
            }
            ConfigChange::WalletSetCap {
                name,
                tx_cap_wei,
                weekly_cap_wei,
            } => {
                let p = (new.payers.iter_mut())
                    .find(|p| &p.name == name)
                    .ok_or_else(|| anyhow!("no wallet called \"{name}\""))?;
                let (old_tx, old_weekly) = (p.tx_cap_wei, p.weekly_cap_wei);
                p.tx_cap_wei = tx_cap_wei.unwrap_or(old_tx);
                p.weekly_cap_wei = weekly_cap_wei.unwrap_or(old_weekly);
                (
                    format!(
                        "Wallet \"{name}\", every payee together: per-payment cap {} -> {}, weekly cap {} -> {}",
                        cap(old_tx),
                        cap(p.tx_cap_wei),
                        cap(old_weekly),
                        cap(p.weekly_cap_wei)
                    ),
                    loosens(old_tx, p.tx_cap_wei) || loosens(old_weekly, p.weekly_cap_wei),
                )
            }
        });
    }
    new.validate()?;
    Ok(Preview {
        data: new,
        lines,
        tags,
        links,
        renames,
        hides,
    })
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
        d.payers.push(crate::store::Payer {
            name: "savings".into(),
            address: Address::repeat_byte(1),
            account: "savings".into(),
            tx_cap_wei: Some(U256::from(10u64)),
            weekly_cap_wei: None,
        });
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
        let wallet = |tx_cap_wei, weekly_cap_wei| ConfigChange::WalletSetCap {
            name: "savings".into(),
            tx_cap_wei,
            weekly_cap_wei,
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
            (
                ConfigChange::PayeeRename {
                    name: "bob".into(),
                    new_name: "robert".into(),
                },
                true,
            ),
            (
                ConfigChange::TagRename {
                    name: "rent".into(),
                    new_name: "housing".into(),
                },
                false,
            ),
            (
                ConfigChange::TagRemove {
                    name: "rent".into(),
                },
                false,
            ),
            (wallet(Some(Some(U256::from(20u64))), None), true), // raise
            (wallet(Some(None), None), true),                    // remove
            (wallet(Some(Some(U256::from(5u64))), None), false), // lower
            (wallet(None, Some(Some(U256::from(5u64)))), false), // a first weekly cap
        ];
        for (c, pw) in cases {
            let lines = preview(&d, &req(vec![c.clone()])).unwrap().lines;
            assert_eq!(lines[0].1, pw, "{c:?}");
        }
    }

    #[test]
    fn preview_changes_a_copy_and_refuses_what_cannot_apply() {
        let d = data();
        let Preview {
            data: new, tags, ..
        } = preview(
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
            ConfigChange::PayeeRename {
                name: "nobody".into(),
                new_name: "x".into(),
            },
            ConfigChange::WalletSetCap {
                name: "nobody".into(),
                tx_cap_wei: Some(None),
                weekly_cap_wei: None,
            },
        ] {
            assert!(preview(&d, &req(vec![c.clone()])).is_err(), "{c:?}");
        }
    }
}
