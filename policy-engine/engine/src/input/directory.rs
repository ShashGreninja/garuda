//! `intent: "directory"` (`config` before D135, no alias): a list of proposed changes to
//! saved payees and tags (D71).

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::admin::cap_change;
use crate::types::{Declared, DirectoryChange, DirectoryRequest, Request};

/// Most changes one file may propose.
pub const MAX_CHANGES: usize = 20;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[allow(dead_code)] // read by the envelope; declared so deny_unknown_fields accepts it
    intent: String,
    changes: Vec<RawChange>,
}

#[derive(Deserialize)]
#[serde(tag = "change", rename_all = "snake_case", deny_unknown_fields)]
enum RawChange {
    /// `address` or `ens`, exactly one. With `ens`, `name` may be left out: it is then the
    /// name's first label (D106).
    PayeeAdd {
        name: Option<String>,
        address: Option<String>,
        ens: Option<String>,
        tx_cap: Option<String>,
        weekly_cap: Option<String>,
        /// In USDC (D187). Given exactly when the ETH cap of the same kind is.
        usdc_tx_cap: Option<String>,
        usdc_weekly_cap: Option<String>,
        /// In USDT (D188), the same rule.
        usdt_tx_cap: Option<String>,
        usdt_weekly_cap: Option<String>,
    },
    /// A cap left out is unchanged; `"none"` removes it.
    PayeeSetCap {
        name: String,
        tx_cap: Option<String>,
        weekly_cap: Option<String>,
        usdc_tx_cap: Option<String>,
        usdc_weekly_cap: Option<String>,
        usdt_tx_cap: Option<String>,
        usdt_weekly_cap: Option<String>,
    },
    PayeeRemove {
        name: String,
    },
    TagAdd {
        name: String,
    },
    /// Payments to `payee` default to `tag` (the card can still change it).
    TagLink {
        payee: String,
        tag: String,
    },
    TagUnlink {
        payee: String,
    },
    /// Hides a tag from new payments (D135).
    TagRemove {
        name: String,
    },
    // Declared (PIPELINE-OUTPUT 3.2, Parsed): validated, then answered `unsupported`.
    PayeeRename {
        name: String,
        new_name: String,
    },
    TagRename {
        name: String,
        new_name: String,
    },
    /// A wallet's own limits (D205): like `payee_set_cap`, a limit left out is unchanged,
    /// `"none"` removes it, and ETH, USDC and USDT are set together.
    WalletSetCap {
        name: String,
        tx_cap: Option<String>,
        weekly_cap: Option<String>,
        usdc_tx_cap: Option<String>,
        usdc_weekly_cap: Option<String>,
        usdt_tx_cap: Option<String>,
        usdt_weekly_cap: Option<String>,
    },
}

pub fn parse(json: &str) -> Result<Request> {
    let raw: Raw = serde_json::from_str(json)?;
    if raw.changes.is_empty() {
        bail!("changes is empty");
    }
    if raw.changes.len() > MAX_CHANGES {
        bail!("at most {MAX_CHANGES} changes are allowed");
    }
    let eth = |s: Option<String>| s.map(|s| super::eth(&s)).transpose();
    // USDC and USDT both have 6 decimals (D187, D188).
    let token = |s: Option<String>, t: &crate::types::Token| {
        s.map(|s| super::units(&s, t.decimals)).transpose()
    };
    // `"none"` removes a token cap, as `cap_change` does an ETH one.
    let token_change = |s: Option<String>,
                        t: &crate::types::Token|
     -> Result<Option<Option<alloy_primitives::U256>>> {
        Ok(match s {
            None => None,
            Some(s) if s.trim().eq_ignore_ascii_case("none") => Some(None),
            Some(s) => Some(Some(super::units(&s, t.decimals)?)),
        })
    };
    let (usdc, usdt) = (&crate::types::USDC, &crate::types::USDT);
    let mut declared = None;
    let changes = raw
        .changes
        .into_iter()
        .enumerate()
        .map(|(i, c)| {
            Ok::<_, anyhow::Error>(Some(match c {
                RawChange::PayeeAdd {
                    name,
                    address,
                    ens,
                    tx_cap,
                    weekly_cap,
                    usdc_tx_cap,
                    usdc_weekly_cap,
                    usdt_tx_cap,
                    usdt_weekly_cap,
                } => {
                    // A cap is set in ETH, USDC and USDT together, or in none (D187, D188).
                    if tx_cap.is_some() != usdc_tx_cap.is_some()
                        || tx_cap.is_some() != usdt_tx_cap.is_some()
                    {
                        bail!(
                            "payee_add sets tx_cap, usdc_tx_cap and usdt_tx_cap together, or none of them"
                        );
                    }
                    if weekly_cap.is_some() != usdc_weekly_cap.is_some()
                        || weekly_cap.is_some() != usdt_weekly_cap.is_some()
                    {
                        bail!(
                            "payee_add sets weekly_cap, usdc_weekly_cap and usdt_weekly_cap together, or none of them"
                        );
                    }
                    let (tx_cap_wei, weekly_cap_wei) = (
                        eth(tx_cap).context("tx_cap")?,
                        eth(weekly_cap).context("weekly_cap")?,
                    );
                    let (usdc_tx_cap, usdc_weekly_cap) = (
                        token(usdc_tx_cap, usdc).context("usdc_tx_cap")?,
                        token(usdc_weekly_cap, usdc).context("usdc_weekly_cap")?,
                    );
                    let (usdt_tx_cap, usdt_weekly_cap) = (
                        token(usdt_tx_cap, usdt).context("usdt_tx_cap")?,
                        token(usdt_weekly_cap, usdt).context("usdt_weekly_cap")?,
                    );
                    match (address, ens) {
                        (Some(address), None) => DirectoryChange::PayeeAdd {
                            name: super::name(name.as_deref().context("payee_add needs name")?)?,
                            address: super::address(&address)?,
                            tx_cap_wei,
                            weekly_cap_wei,
                            ens: None,
                            usdc_tx_cap,
                            usdc_weekly_cap,
                            usdt_tx_cap,
                            usdt_weekly_cap,
                        },
                        (None, Some(ens)) => {
                            let ens = crate::ens::name(&ens).context("ens")?;
                            let name = match name {
                                Some(n) => super::name(&n).context("name")?,
                                None => super::name(crate::ens::label(&ens)).with_context(|| {
                                    format!("{ens}'s first label can't be a payee name; give one with name")
                                })?,
                            };
                            DirectoryChange::PayeeAddEns {
                                name,
                                ens,
                                tx_cap_wei,
                                weekly_cap_wei,
                                usdc_tx_cap,
                                usdc_weekly_cap,
                                usdt_tx_cap,
                                usdt_weekly_cap,
                            }
                        }
                        _ => bail!("payee_add takes address or ens, exactly one"),
                    }
                }
                RawChange::PayeeSetCap {
                    name,
                    tx_cap,
                    weekly_cap,
                    usdc_tx_cap,
                    usdc_weekly_cap,
                    usdt_tx_cap,
                    usdt_weekly_cap,
                } => {
                    if [
                        &tx_cap,
                        &weekly_cap,
                        &usdc_tx_cap,
                        &usdc_weekly_cap,
                        &usdt_tx_cap,
                        &usdt_weekly_cap,
                    ]
                        .iter()
                        .all(|c| c.is_none())
                    {
                        bail!("payee_set_cap changes no cap");
                    }
                    DirectoryChange::PayeeSetCap {
                        name: super::name(&name)?,
                        tx_cap_wei: cap_change(tx_cap).context("tx_cap")?,
                        weekly_cap_wei: cap_change(weekly_cap).context("weekly_cap")?,
                        usdc_tx_cap: token_change(usdc_tx_cap, usdc).context("usdc_tx_cap")?,
                        usdc_weekly_cap: token_change(usdc_weekly_cap, usdc)
                            .context("usdc_weekly_cap")?,
                        usdt_tx_cap: token_change(usdt_tx_cap, usdt).context("usdt_tx_cap")?,
                        usdt_weekly_cap: token_change(usdt_weekly_cap, usdt)
                            .context("usdt_weekly_cap")?,
                    }
                }
                RawChange::PayeeRemove { name } => DirectoryChange::PayeeRemove {
                    name: super::name(&name)?,
                },
                RawChange::TagAdd { name } => DirectoryChange::TagAdd {
                    name: super::name(&name)?,
                },
                RawChange::TagLink { payee, tag } => DirectoryChange::TagLink {
                    payee: super::payee(&payee).context("payee")?,
                    tag: super::name(&tag).context("tag")?,
                },
                RawChange::TagUnlink { payee } => DirectoryChange::TagUnlink {
                    payee: super::payee(&payee).context("payee")?,
                },
                RawChange::TagRemove { name } => DirectoryChange::TagRemove {
                    name: super::name(&name)?,
                },
                RawChange::PayeeRename { name, new_name } => {
                    super::name(&name)?;
                    super::name(&new_name).context("new_name")?;
                    declared.get_or_insert("payee_rename");
                    return Ok(None);
                }
                RawChange::TagRename { name, new_name } => {
                    super::name(&name)?;
                    super::name(&new_name).context("new_name")?;
                    declared.get_or_insert("tag_rename");
                    return Ok(None);
                }
                RawChange::WalletSetCap {
                    name,
                    tx_cap,
                    weekly_cap,
                    usdc_tx_cap,
                    usdc_weekly_cap,
                    usdt_tx_cap,
                    usdt_weekly_cap,
                } => {
                    if [
                        &tx_cap,
                        &weekly_cap,
                        &usdc_tx_cap,
                        &usdc_weekly_cap,
                        &usdt_tx_cap,
                        &usdt_weekly_cap,
                    ]
                    .iter()
                    .all(|c| c.is_none())
                    {
                        bail!("wallet_set_cap changes no limit");
                    }
                    DirectoryChange::WalletSetCap {
                        name: super::name(&name)?,
                        tx_cap_wei: cap_change(tx_cap).context("tx_cap")?,
                        weekly_cap_wei: cap_change(weekly_cap).context("weekly_cap")?,
                        usdc_tx_cap: token_change(usdc_tx_cap, usdc).context("usdc_tx_cap")?,
                        usdc_weekly_cap: token_change(usdc_weekly_cap, usdc)
                            .context("usdc_weekly_cap")?,
                        usdt_tx_cap: token_change(usdt_tx_cap, usdt).context("usdt_tx_cap")?,
                        usdt_weekly_cap: token_change(usdt_weekly_cap, usdt)
                            .context("usdt_weekly_cap")?,
                    }
                }
            }))
            .with_context(|| format!("changes[{i}]"))
        })
        .collect::<Result<Vec<_>>>()?;
    if let Some(change) = declared {
        return Ok(Request::Declared(Declared::DirectoryChange { change }));
    }
    Ok(Request::Directory(DirectoryRequest {
        changes: changes.into_iter().flatten().collect(),
    }))
}

#[cfg(test)]
mod tests {
    use alloy_primitives::{Address, U256};

    use crate::input::parse;
    use crate::types::{DirectoryChange, Request};

    const A: &str = "0x0000000000000000000000000000000000000001";

    fn cfg(changes: &str) -> anyhow::Result<Vec<DirectoryChange>> {
        match parse(&format!(
            r#"{{"intent":"directory","requested_at":1,"changes":{changes}}}"#
        ))? {
            Request::Directory(c) => Ok(c.changes),
            _ => unreachable!(),
        }
    }

    #[test]
    fn parses_every_change() {
        let c = cfg(&format!(
            r#"[{{"change":"payee_add","name":"Vinay","address":"{A}","weekly_cap":"0.5","usdc_weekly_cap":"25.5","usdt_weekly_cap":"20"}},
                {{"change":"payee_set_cap","name":"bob","tx_cap":"none","usdc_tx_cap":"none","usdt_tx_cap":"none"}},
                {{"change":"payee_remove","name":"carol"}},
                {{"change":"tag_add","name":"rent"}},
                {{"change":"tag_remove","name":"Food"}}]"#
        ))
        .unwrap();
        let ens = |change: &str| cfg(&format!("[{change}]"));
        let r = ens(r#"{"change":"payee_add","ens":"Pay.Alice.eth"}"#).unwrap();
        assert_eq!(
            r[0],
            DirectoryChange::PayeeAddEns {
                name: "pay".into(),
                ens: "pay.alice.eth".into(),
                tx_cap_wei: None,
                weekly_cap_wei: None,
                usdc_tx_cap: None,
                usdc_weekly_cap: None,
                usdt_tx_cap: None,
                usdt_weekly_cap: None,
            },
            "the name defaults to the first label"
        );
        assert!(ens(r#"{"change":"payee_add","ens":"alice.eth","address":"0x0000000000000000000000000000000000000001"}"#).is_err());
        assert!(ens(r#"{"change":"payee_add","name":"alice"}"#).is_err());
        assert!(ens(r#"{"change":"payee_add","ens":"alice.xyz"}"#).is_err());
        // A first label over 32 characters can't be the payee's name: one is asked for.
        let long = format!(r#"{{"change":"payee_add","ens":"{}.eth"}}"#, "a".repeat(40));
        let e = format!("{:#}", ens(&long).unwrap_err());
        assert!(e.contains("give one with name"), "{e}");
        let named = format!(
            r#"{{"change":"payee_add","name":"al","ens":"{}.eth"}}"#,
            "a".repeat(40)
        );
        assert!(ens(&named).is_ok());
        assert_eq!(
            c[0],
            DirectoryChange::PayeeAdd {
                name: "vinay".into(),
                address: Address::with_last_byte(1),
                tx_cap_wei: None,
                weekly_cap_wei: Some(U256::from(5u64) * U256::from(10u64).pow(U256::from(17u64))),
                ens: None,
                usdc_tx_cap: None,
                usdc_weekly_cap: Some(U256::from(25_500_000u64)),
                usdt_tx_cap: None,
                usdt_weekly_cap: Some(U256::from(20_000_000u64)),
            }
        );
        // D187: an ETH cap without its USDC twin (or the reverse) is refused.
        assert!(
            ens(&format!(
                r#"{{"change":"payee_add","name":"x","address":"{A}","tx_cap":"1"}}"#
            ))
            .is_err()
        );
        assert!(
            ens(&format!(
                r#"{{"change":"payee_add","name":"x","address":"{A}","usdc_weekly_cap":"1"}}"#
            ))
            .is_err()
        );
        // D188: the same for USDT; and its amounts have 6 decimals.
        assert!(
            ens(&format!(
                r#"{{"change":"payee_add","name":"x","address":"{A}","tx_cap":"1","usdc_tx_cap":"1"}}"#
            ))
            .is_err()
        );
        assert!(
            ens(&format!(
                r#"{{"change":"payee_add","name":"x","address":"{A}","tx_cap":"1","usdc_tx_cap":"1","usdt_tx_cap":"1.0000001"}}"#
            ))
            .is_err()
        );
        assert_eq!(
            c[1],
            DirectoryChange::PayeeSetCap {
                name: "bob".into(),
                tx_cap_wei: Some(None),
                weekly_cap_wei: None,
                usdc_tx_cap: Some(None),
                usdc_weekly_cap: None,
                usdt_tx_cap: Some(None),
                usdt_weekly_cap: None,
            }
        );
        assert_eq!(
            c[4],
            DirectoryChange::TagRemove {
                name: "food".into()
            }
        );
        assert_eq!(c.len(), 5);
    }

    #[test]
    fn refuses_bad_changes() {
        for bad in [
            "[]",
            r#"[{"change":"password_set"}]"#,
            r#"[{"change":"tag_add","name":"rent","extra":1}]"#,
            r#"[{"change":"payee_add","name":"x","address":"0x12"}]"#,
            r#"[{"change":"payee_set_cap","name":"bob"}]"#,
            r#"[{"change":"payee_remove","name":"\u001b[2J"}]"#,
            r#"[{"change":"payee_set_cap","name":"bob","weekly_cap":"-1"}]"#,
        ] {
            assert!(cfg(bad).is_err(), "{bad}");
        }
        let many = format!(
            "[{}]",
            vec![r#"{"change":"tag_add","name":"a"}"#; 21].join(",")
        );
        assert!(cfg(&many).is_err());
    }
}
