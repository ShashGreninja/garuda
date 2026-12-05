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
use crate::store::TokenCaps;
use crate::store::{Data, Payee};
use crate::types::{Asset, TOKENS, Token, USDC, USDT};
use crate::types::{DirectoryChange, DirectoryRequest, PayeeRef};

fn cap(c: Option<U256>) -> String {
    c.map_or_else(|| "none".into(), |w| format!("{} ETH", fmt_eth(w)))
}

fn token_cap(t: &'static Token, c: Option<U256>) -> String {
    c.map_or_else(|| "none".into(), |u| Asset::Token(t).show(u))
}

/// Each cap kind is set in ETH and in every token, or in none of them (D187, D188): a payee
/// capped in one asset and not another would be uncapped in that one.
fn check_pairs(p: &Payee) -> Result<()> {
    for t in TOKENS {
        let (tx, weekly) = p.caps(Asset::Token(t));
        let lower = t.symbol.to_ascii_lowercase();
        if p.tx_cap_wei.is_some() != tx.is_some() {
            bail!(
                "\"{}\" would have a per-payment cap in ETH or {} but not both; set or remove them together (tx_cap and {lower}_tx_cap)",
                p.name,
                t.symbol
            );
        }
        if p.weekly_cap_wei.is_some() != weekly.is_some() {
            bail!(
                "\"{}\" would have a weekly cap in ETH or {} but not both; set or remove them together (weekly_cap and {lower}_weekly_cap)",
                p.name,
                t.symbol
            );
        }
    }
    Ok(())
}

fn set_token(p: &mut Payee, t: &'static Token, tx: Option<U256>, weekly: Option<U256>) {
    if tx.is_none() && weekly.is_none() {
        p.token_caps.remove(t.symbol);
    } else {
        p.token_caps
            .insert(t.symbol.into(), TokenCaps { tx, weekly });
    }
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
                usdc_tx_cap,
                usdc_weekly_cap,
                usdt_tx_cap,
                usdt_weekly_cap,
            } => {
                let mut p = Payee {
                    name: name.clone(),
                    address: *address,
                    tx_cap_wei: *tx_cap_wei,
                    weekly_cap_wei: *weekly_cap_wei,
                    ens: ens.clone(),
                    token_caps: Default::default(),
                    retiring: None,
                };
                set_token(&mut p, &USDC, *usdc_tx_cap, *usdc_weekly_cap);
                set_token(&mut p, &USDT, *usdt_tx_cap, *usdt_weekly_cap);
                check_pairs(&p)?;
                new.add_payee(p)?;
                let mut from = ens
                    .as_deref()
                    .map(|e| format!(" (from {e}, kept as this address)"))
                    .unwrap_or_default();
                if let Some(r) = data.retired_by_address(*address) {
                    from.push_str(&format!(
                        " (this address was \"{}\", retired {})",
                        r.name,
                        crate::batch::mandate::fmt_day((r.retired_at / 86_400) as i64)
                    ));
                }
                (
                    format!(
                        "Add payee \"{name}\" = {address}{from}, per-tx cap {} / {} / {}, weekly cap {} / {} / {}",
                        cap(*tx_cap_wei),
                        token_cap(&USDC, *usdc_tx_cap),
                        token_cap(&USDT, *usdt_tx_cap),
                        cap(*weekly_cap_wei),
                        token_cap(&USDC, *usdc_weekly_cap),
                        token_cap(&USDT, *usdt_weekly_cap)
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
                usdc_tx_cap,
                usdc_weekly_cap,
                usdt_tx_cap,
                usdt_weekly_cap,
            } => {
                let p = (new.payees.iter_mut())
                    .find(|p| &p.name == name)
                    .ok_or_else(|| anyhow!("no payee called \"{name}\""))?;
                let (old_tx, old_weekly) = (p.tx_cap_wei, p.weekly_cap_wei);
                p.tx_cap_wei = tx_cap_wei.unwrap_or(old_tx);
                p.weekly_cap_wei = weekly_cap_wei.unwrap_or(old_weekly);
                let mut text = format!(
                    "\"{name}\": per-tx cap {} -> {}, weekly cap {} -> {}",
                    cap(old_tx),
                    cap(p.tx_cap_wei),
                    cap(old_weekly),
                    cap(p.weekly_cap_wei)
                );
                let mut loosened =
                    loosens(old_tx, p.tx_cap_wei) || loosens(old_weekly, p.weekly_cap_wei);
                for (t, tx, weekly) in [
                    (&USDC, usdc_tx_cap, usdc_weekly_cap),
                    (&USDT, usdt_tx_cap, usdt_weekly_cap),
                ] {
                    let (old_ttx, old_tweekly) = p.caps(Asset::Token(t));
                    let (ttx, tweekly) = (tx.unwrap_or(old_ttx), weekly.unwrap_or(old_tweekly));
                    set_token(p, t, ttx, tweekly);
                    if (old_ttx, old_tweekly) != (ttx, tweekly) {
                        text += &format!(
                            "; {} per-tx cap {} -> {}, weekly cap {} -> {}",
                            t.symbol,
                            token_cap(t, old_ttx),
                            token_cap(t, ttx),
                            token_cap(t, old_tweekly),
                            token_cap(t, tweekly)
                        );
                    }
                    loosened |= loosens(old_ttx, ttx) || loosens(old_tweekly, tweekly);
                }
                check_pairs(p)?;
                (text, loosened)
            }
            // A wallet's own limits (D205): loosening one takes the policy password.
            DirectoryChange::WalletSetCap {
                name,
                tx_cap_wei,
                weekly_cap_wei,
                usdc_tx_cap,
                usdc_weekly_cap,
                usdt_tx_cap,
                usdt_weekly_cap,
            } => {
                let address = (new.payers.iter())
                    .find(|p| &p.name == name)
                    .map(|p| p.address)
                    .ok_or_else(|| anyhow!("no wallet called \"{name}\""))?;
                let key = crate::store::key(address);
                let mut w = new.wallet_caps.get(&key).cloned().unwrap_or_default();
                let (old_tx, old_weekly) = (w.tx_cap_wei, w.weekly_cap_wei);
                w.tx_cap_wei = tx_cap_wei.unwrap_or(old_tx);
                w.weekly_cap_wei = weekly_cap_wei.unwrap_or(old_weekly);
                let mut text = format!(
                    "wallet \"{name}\": per-payment limit {} -> {}, weekly limit {} -> {}",
                    cap(old_tx),
                    cap(w.tx_cap_wei),
                    cap(old_weekly),
                    cap(w.weekly_cap_wei)
                );
                let mut loosened =
                    loosens(old_tx, w.tx_cap_wei) || loosens(old_weekly, w.weekly_cap_wei);
                for (t, tx, weekly) in [
                    (&USDC, usdc_tx_cap, usdc_weekly_cap),
                    (&USDT, usdt_tx_cap, usdt_weekly_cap),
                ] {
                    let (old_ttx, old_tweekly) = w.caps(Asset::Token(t));
                    let (ttx, tweekly) = (tx.unwrap_or(old_ttx), weekly.unwrap_or(old_tweekly));
                    if ttx.is_none() && tweekly.is_none() {
                        w.token_caps.remove(t.symbol);
                    } else {
                        w.token_caps.insert(
                            t.symbol.into(),
                            crate::store::TokenCaps { tx: ttx, weekly: tweekly },
                        );
                    }
                    if (old_ttx, old_tweekly) != (ttx, tweekly) {
                        text += &format!(
                            "; {} per-payment limit {} -> {}, weekly limit {} -> {}",
                            t.symbol,
                            token_cap(t, old_ttx),
                            token_cap(t, ttx),
                            token_cap(t, old_tweekly),
                            token_cap(t, tweekly)
                        );
                    }
                    loosened |= loosens(old_ttx, ttx) || loosens(old_tweekly, tweekly);
                    // Set together, as a payee's caps are: a limit in ETH only would leave the
                    // wallet unlimited in that token.
                    let (lower, sym) = (t.symbol.to_ascii_lowercase(), t.symbol);
                    if w.tx_cap_wei.is_some() != ttx.is_some() {
                        bail!("wallet \"{name}\" would have a per-payment limit in ETH or {sym} but not both; set or remove them together (tx_cap and {lower}_tx_cap)");
                    }
                    if w.weekly_cap_wei.is_some() != tweekly.is_some() {
                        bail!("wallet \"{name}\" would have a weekly limit in ETH or {sym} but not both; set or remove them together (weekly_cap and {lower}_weekly_cap)");
                    }
                }
                if w.is_empty() {
                    new.wallet_caps.remove(&key);
                } else {
                    new.wallet_caps.insert(key, w);
                }
                (text, loosened)
            }
            // A removed payee is retired, never deleted (D140). The daemon turns this into
            // "retiring" when a live mandate still pays it.
            DirectoryChange::PayeeRemove { name } => {
                let p = (new.payees.iter())
                    .find(|p| &p.name == name)
                    .cloned()
                    .ok_or_else(|| anyhow!("no payee called \"{name}\""))?;
                new.retire(name, crate::store::now());
                let capped = p.tx_cap_wei.is_some()
                    || p.weekly_cap_wei.is_some()
                    || !p.token_caps.is_empty();
                (
                    format!(
                        "Retire payee \"{name}\" ({}): kept as retired, and a payment to this address is flagged",
                        p.address
                    ),
                    capped,
                )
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
            token_caps: ["USDC", "USDT"]
                .map(|s| {
                    (
                        s.to_string(),
                        TokenCaps {
                            tx: Some(U256::from(10u64)),
                            weekly: None,
                        },
                    )
                })
                .into(),
            retiring: None,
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
            usdc_tx_cap: Some(tx),
            usdc_weekly_cap: None,
            usdt_tx_cap: Some(tx),
            usdt_weekly_cap: None,
        };
        let cases = [
            (
                DirectoryChange::PayeeAdd {
                    name: "vinay".into(),
                    address: Address::repeat_byte(3),
                    tx_cap_wei: None,
                    weekly_cap_wei: None,
                    ens: None,
                    usdc_tx_cap: None,
                    usdc_weekly_cap: None,
                    usdt_tx_cap: None,
                    usdt_weekly_cap: None,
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

    // regression: D205
    #[test]
    fn a_wallet_limit_is_set_in_every_asset_and_loosening_it_takes_the_password() {
        let mut d = data();
        d.payers.push(crate::store::Payer {
            name: "savings".into(),
            address: Address::repeat_byte(9),
            account: "savings".into(),
            locked: false,
            ledger: None,
        });
        let set = |v: Option<U256>| DirectoryChange::WalletSetCap {
            name: "savings".into(),
            tx_cap_wei: None,
            weekly_cap_wei: Some(v),
            usdc_tx_cap: None,
            usdc_weekly_cap: Some(v),
            usdt_tx_cap: None,
            usdt_weekly_cap: Some(v),
        };
        // A first limit tightens: no password; the store keeps it by address.
        let (new, lines, _, _, _) = preview(&d, &req(vec![set(Some(U256::from(100u64)))])).unwrap();
        assert!(!lines[0].1, "{lines:?}");
        assert!(lines[0].0.starts_with(
            "wallet \"savings\": per-payment limit none -> none, weekly limit none -> "
        ));
        let w = new.wallet_caps_of(Address::repeat_byte(9));
        assert_eq!(w.weekly_cap_wei, Some(U256::from(100u64)));
        assert_eq!(w.caps(Asset::Token(&USDC)).1, Some(U256::from(100u64)));
        // Raising or removing it loosens: password. Lowering doesn't.
        for (v, pw) in [
            (Some(U256::from(200u64)), true),
            (None, true),
            (Some(U256::from(50u64)), false),
        ] {
            let (_, lines, _, _, _) = preview(&new, &req(vec![set(v)])).unwrap();
            assert_eq!(lines[0].1, pw, "{v:?}");
        }
        let (gone, _, _, _, _) = preview(&new, &req(vec![set(None)])).unwrap();
        assert!(
            gone.wallet_caps.is_empty(),
            "removing every limit forgets the wallet"
        );
        // ETH only would leave the wallet unlimited in tokens; an unknown wallet is refused.
        let eth_only = DirectoryChange::WalletSetCap {
            name: "savings".into(),
            tx_cap_wei: Some(Some(U256::from(1u64))),
            weekly_cap_wei: None,
            usdc_tx_cap: None,
            usdc_weekly_cap: None,
            usdt_tx_cap: None,
            usdt_weekly_cap: None,
        };
        assert!(
            preview(&d, &req(vec![eth_only]))
                .unwrap_err()
                .to_string()
                .contains("set or remove them together")
        );
        let unknown = DirectoryChange::WalletSetCap {
            name: "nope".into(),
            tx_cap_wei: None,
            weekly_cap_wei: Some(None),
            usdc_tx_cap: None,
            usdc_weekly_cap: Some(None),
            usdt_tx_cap: None,
            usdt_weekly_cap: Some(None),
        };
        assert!(preview(&d, &req(vec![unknown])).is_err());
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
                usdc_tx_cap: None,
                usdc_weekly_cap: None,
                usdt_tx_cap: None,
                usdt_weekly_cap: None,
            },
            // D187: a cap in one asset only.
            DirectoryChange::PayeeSetCap {
                name: "bob".into(),
                tx_cap_wei: Some(None),
                weekly_cap_wei: None,
                usdc_tx_cap: None,
                usdc_weekly_cap: None,
                usdt_tx_cap: None,
                usdt_weekly_cap: None,
            },
        ] {
            assert!(preview(&d, &req(vec![c])).is_err());
        }
    }

    /// D187: USDC caps are set beside the ETH ones and a raise needs the password.
    #[test]
    fn usdc_caps_go_with_the_eth_ones() {
        let d = data();
        let (new, lines, _, _, _) = preview(
            &d,
            &req(vec![DirectoryChange::PayeeSetCap {
                name: "bob".into(),
                tx_cap_wei: None,
                weekly_cap_wei: None,
                usdc_tx_cap: Some(Some(U256::from(50u64))),
                usdc_weekly_cap: None,
                usdt_tx_cap: None,
                usdt_weekly_cap: None,
            }]),
        )
        .unwrap();
        assert!(lines[0].1, "raising the USDC cap needs the password");
        assert_eq!(
            new.payees[0].caps(Asset::Token(&USDC)),
            (Some(U256::from(50u64)), None)
        );
    }

    /// D188: USDT caps go with the ETH ones like USDC's: a raise needs the password, a
    /// lowering doesn't, and removing the ETH cap alone is refused.
    #[test]
    fn usdt_caps_go_with_the_eth_ones() {
        let d = data();
        let usdt = |tx| DirectoryChange::PayeeSetCap {
            name: "bob".into(),
            tx_cap_wei: None,
            weekly_cap_wei: None,
            usdc_tx_cap: None,
            usdc_weekly_cap: None,
            usdt_tx_cap: Some(tx),
            usdt_weekly_cap: None,
        };
        let (new, lines, ..) = preview(&d, &req(vec![usdt(Some(U256::from(50u64)))])).unwrap();
        assert!(lines[0].1, "raising the USDT cap needs the password");
        assert!(lines[0].0.contains("USDT per-tx cap"), "{}", lines[0].0);
        assert_eq!(
            new.payees[0].caps(Asset::Token(&USDT)),
            (Some(U256::from(50u64)), None)
        );
        assert_eq!(
            new.payees[0].caps(Asset::Token(&USDC)),
            (Some(U256::from(10u64)), None),
            "USDC is untouched"
        );
        let (_, lines, ..) = preview(&d, &req(vec![usdt(Some(U256::from(5u64)))])).unwrap();
        assert!(!lines[0].1, "lowering it doesn't");
        let e = preview(&d, &req(vec![usdt(None)])).unwrap_err().to_string();
        assert!(e.contains("usdt_tx_cap"), "{e}");
    }
}
