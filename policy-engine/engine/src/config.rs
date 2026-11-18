//! f03_engine_refactor. Previews a `directory` request (`config` before D135); the daemon applies it after approval (D71).
//!
//! The changes are applied to a copy of the store first, so one that can't apply rejects
//! the whole request before anything is shown. Adding a payee, loosening a cap and removing
//! a capped payee need the policy password (D69). The screen shows only parsed names
//! (`input::name`) and checksummed addresses.

use alloy_primitives::{Address, U256};
use anyhow::{Result, anyhow, bail};

use crate::admin::loosens;
use crate::input::fmt_eth;
use crate::store::{Data, Payee};
use crate::types::{DirectoryChange, DirectoryRequest, PayeeRef};

fn cap(c: Option<U256>) -> String {
    c.map_or_else(|| "none".into(), |w| format!("{} ETH", fmt_eth(w)))
}

/// A cap in a token's units ("25 USDT", "none").
fn token_cap(c: Option<U256>, symbol: &str) -> String {
    let decimals = crate::token::asset(symbol).map_or(0, |a| a.decimals);
    c.map_or_else(
        || "none".into(),
        |u| {
            format!(
                "{} {symbol}",
                crate::input::fmt_units(u, usize::from(decimals))
            )
        },
    )
}

/// One screen line per change and whether it needs the policy password.
type Lines = Vec<(String, bool)>;

/// A payee address and the tag its payments default to (`None`: unlink).
pub type Link = (Address, Option<String>);

/// The store after every change, its screen lines, the tags to add to the history, the
/// payee-tag links to set and the tags to hide (all three in the history database).
pub type Preview = (Data, Lines, Vec<String>, Vec<Link>, Vec<String>);

pub fn preview(data: &Data, req: &DirectoryRequest) -> Result<Preview> {
    let mut new = data.clone();
    let mut lines = Vec::new();
    let mut tags = Vec::new();
    let mut links = Vec::new();
    let mut removed = Vec::new();
    // A name must be saved (after the earlier changes in this request); an address is taken
    // as typed. The line shows both, so the user sees which account the link is for.
    let resolve = |d: &Data, p: &PayeeRef| -> Result<(Address, String)> {
        match p {
            PayeeRef::Address(a) => Ok((*a, a.to_string())),
            PayeeRef::Name(n) => (d.payees.iter())
                .find(|q| &q.name == n)
                .map(|q| (q.address, format!("\"{n}\" ({})", q.address)))
                .ok_or_else(|| anyhow!("no payee called \"{n}\"")),
            // Only a saved one: a link never looks a name up (D106).
            PayeeRef::Ens(n) => d
                .payee_by_ens(n)
                .map(|q| (q.address, format!("\"{}\" ({n}, {})", q.name, q.address)))
                .ok_or_else(|| anyhow!("no payee was saved from {n}")),
        }
    };
    for c in &req.changes {
        lines.push(match c {
            DirectoryChange::PayeeAdd {
                name,
                address,
                tx_cap_wei,
                weekly_cap_wei,
                ens,
            } => {
                new.add_payee(Payee {
                    name: name.clone(),
                    address: *address,
                    tx_cap_wei: *tx_cap_wei,
                    weekly_cap_wei: *weekly_cap_wei,
                    ens: ens.clone(),
                    token_caps: Default::default(),
                })?;
                let from = ens
                    .as_deref()
                    .map(|e| format!(" (from {e}, kept as this address)"))
                    .unwrap_or_default();
                (
                    format!(
                        "Add payee \"{name}\" = {address}{from}, per-tx cap {}, weekly cap {}",
                        cap(*tx_cap_wei),
                        cap(*weekly_cap_wei)
                    ),
                    true,
                )
            }
            DirectoryChange::PayeeAddEns { ens, .. } => {
                bail!("{ens} must be looked up before it can be saved; the daemon does that")
            }
            DirectoryChange::PayeeSetCap {
                name,
                tx_cap_wei,
                weekly_cap_wei,
                asset: Some(symbol),
            } => {
                let p = (new.payees.iter_mut())
                    .find(|p| &p.name == name)
                    .ok_or_else(|| anyhow!("no payee called \"{name}\""))?;
                let caps = p.token_caps.entry(symbol.to_string()).or_default();
                let (old_tx, old_weekly) = (caps.tx_cap, caps.weekly_cap);
                caps.tx_cap = tx_cap_wei.unwrap_or(old_tx);
                caps.weekly_cap = weekly_cap_wei.unwrap_or(old_weekly);
                let (new_tx, new_weekly) = (caps.tx_cap, caps.weekly_cap);
                if new_tx.is_none() && new_weekly.is_none() {
                    p.token_caps.remove(*symbol);
                }
                (
                    format!(
                        "\"{name}\": {symbol} per-tx cap {} -> {}, {symbol} weekly cap {} -> {}",
                        token_cap(old_tx, symbol),
                        token_cap(new_tx, symbol),
                        token_cap(old_weekly, symbol),
                        token_cap(new_weekly, symbol)
                    ),
                    loosens(old_tx, new_tx) || loosens(old_weekly, new_weekly),
                )
            }
            DirectoryChange::PayeeSetCap {
                name,
                tx_cap_wei,
                weekly_cap_wei,
                asset: None,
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
            DirectoryChange::PayeeRemove { name } => {
                let i = (new.payees.iter())
                    .position(|p| &p.name == name)
                    .ok_or_else(|| anyhow!("no payee called \"{name}\""))?;
                let p = new.payees.remove(i);
                let capped = p.capped();
                (format!("Remove payee \"{name}\" ({})", p.address), capped)
            }
            DirectoryChange::TagAdd { name } => {
                tags.push(name.clone());
                (format!("Add tag \"{name}\""), false)
            }
            DirectoryChange::TagLink { payee, tag } => {
                let (address, shown) = resolve(&new, payee)?;
                links.push((address, Some(tag.clone())));
                (
                    format!("Tag payments to {shown} \"{tag}\" by default"),
                    false,
                )
            }
            DirectoryChange::TagUnlink { payee } => {
                let (address, shown) = resolve(&new, payee)?;
                links.push((address, None));
                (
                    format!("Stop tagging payments to {shown} by default"),
                    false,
                )
            }
            // Hiding a tag loosens nothing: no password (D135). Whether it exists is the
            // history's to say; the daemon checks before the confirm.
            DirectoryChange::TagRemove { name } => {
                if name == crate::storage::DEFAULT_TAG {
                    bail!(
                        "\"{name}\" can't be removed: it is the default for payments without a tag"
                    );
                }
                removed.push(name.clone());
                (
                    format!("Remove tag \"{name}\" from new payments (past payments keep it)"),
                    false,
                )
            }
        });
    }
    new.validate()?;
    Ok((new, lines, tags, links, removed))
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
            ens: None,
            token_caps: Default::default(),
        })
        .unwrap();
        d
    }

    fn req(changes: Vec<DirectoryChange>) -> DirectoryRequest {
        DirectoryRequest { changes }
    }

    #[test]
    fn what_needs_the_password() {
        let d = data();
        let set = |tx| DirectoryChange::PayeeSetCap {
            name: "bob".into(),
            tx_cap_wei: Some(tx),
            weekly_cap_wei: None,
            asset: None,
        };
        let cases = [
            (
                DirectoryChange::PayeeAdd {
                    name: "vinay".into(),
                    address: Address::repeat_byte(3),
                    tx_cap_wei: None,
                    weekly_cap_wei: None,
                    ens: None,
                },
                true,
            ),
            (set(Some(U256::from(20u64))), true), // raise
            (set(None), true),                    // remove the cap
            (set(Some(U256::from(5u64))), false), // lower
            (DirectoryChange::PayeeRemove { name: "bob".into() }, true),
            (
                DirectoryChange::TagAdd {
                    name: "rent".into(),
                },
                false,
            ),
            (
                DirectoryChange::TagRemove {
                    name: "rent".into(),
                },
                false,
            ),
        ];
        for (c, pw) in cases {
            let (_, lines, _, _, _) = preview(&d, &req(vec![c.clone()])).unwrap();
            assert_eq!(lines[0].1, pw, "{c:?}");
        }
    }

    #[test]
    fn usdt_caps_are_separate_and_need_the_password_to_loosen() {
        let usdt = |tx: Option<U256>, weekly: Option<Option<U256>>| DirectoryChange::PayeeSetCap {
            name: "bob".into(),
            tx_cap_wei: tx.map(Some),
            weekly_cap_wei: weekly,
            asset: Some("USDT"),
        };
        // A first USDT cap tightens: no password; bob's ETH cap is untouched.
        let (new, lines, ..) = preview(
            &data(),
            &req(vec![usdt(Some(U256::from(25_000_000u64)), None)]),
        )
        .unwrap();
        assert!(!lines[0].1);
        assert_eq!(
            lines[0].0,
            "\"bob\": USDT per-tx cap none -> 25 USDT, USDT weekly cap none -> none"
        );
        let bob = &new.payees[0];
        assert_eq!(
            bob.caps(Some("USDT")),
            (Some(U256::from(25_000_000u64)), None)
        );
        assert_eq!(bob.caps(None).0, Some(U256::from(10u64)));
        // Raising it, or removing it, needs the password; removing every USDT cap drops
        // the entry.
        let (_, lines, ..) = preview(
            &new,
            &req(vec![usdt(Some(U256::from(30_000_000u64)), None)]),
        )
        .unwrap();
        assert!(lines[0].1);
        let gone = DirectoryChange::PayeeSetCap {
            name: "bob".into(),
            tx_cap_wei: Some(None),
            weekly_cap_wei: None,
            asset: Some("USDT"),
        };
        let (after, lines, ..) = preview(&new, &req(vec![gone])).unwrap();
        assert!(lines[0].1);
        assert!(after.payees[0].token_caps.is_empty());
        // A payee with only a USDT cap is capped: removing it needs the password.
        let mut only_usdt = new.clone();
        only_usdt.payees[0].tx_cap_wei = None;
        let (_, lines, ..) = preview(
            &only_usdt,
            &req(vec![DirectoryChange::PayeeRemove { name: "bob".into() }]),
        )
        .unwrap();
        assert!(lines[0].1);
    }

    #[test]
    fn preview_changes_a_copy_and_refuses_what_cannot_apply() {
        let d = data();
        let (new, _, tags, _, _) = preview(
            &d,
            &req(vec![
                DirectoryChange::PayeeRemove { name: "bob".into() },
                DirectoryChange::TagAdd {
                    name: "rent".into(),
                },
            ]),
        )
        .unwrap();
        assert!(new.payees.is_empty());
        assert_eq!(d.payees.len(), 1, "the original is untouched");
        assert_eq!(tags, ["rent"]);

        for c in [
            DirectoryChange::PayeeRemove {
                name: "nobody".into(),
            },
            DirectoryChange::TagRemove {
                name: "uncategorized".into(),
            },
            DirectoryChange::PayeeAdd {
                name: "bob2".into(),
                address: Address::repeat_byte(2), // bob's address
                tx_cap_wei: None,
                weekly_cap_wei: None,
                ens: None,
            },
        ] {
            assert!(preview(&d, &req(vec![c])).is_err());
        }
    }
}
