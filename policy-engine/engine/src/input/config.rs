//! `intent: "config"`: a list of proposed changes to saved payees and tags (D70).

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::admin::cap_change;
use crate::types::{ConfigChange, ConfigRequest};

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
    PayeeAdd {
        name: String,
        address: String,
        tx_cap: Option<String>,
        weekly_cap: Option<String>,
    },
    /// A cap left out is unchanged; `"none"` removes it.
    PayeeSetCap {
        name: String,
        tx_cap: Option<String>,
        weekly_cap: Option<String>,
    },
    PayeeRemove {
        name: String,
    },
    TagAdd {
        name: String,
    },
}

pub fn parse(json: &str) -> Result<ConfigRequest> {
    let raw: Raw = serde_json::from_str(json)?;
    if raw.changes.is_empty() {
        bail!("changes is empty");
    }
    if raw.changes.len() > MAX_CHANGES {
        bail!("at most {MAX_CHANGES} changes are allowed");
    }
    let eth = |s: Option<String>| s.map(|s| super::eth(&s)).transpose();
    let changes = raw
        .changes
        .into_iter()
        .enumerate()
        .map(|(i, c)| {
            Ok::<_, anyhow::Error>(match c {
                RawChange::PayeeAdd {
                    name,
                    address,
                    tx_cap,
                    weekly_cap,
                } => ConfigChange::PayeeAdd {
                    name: super::name(&name)?,
                    address: super::address(&address)?,
                    tx_cap_wei: eth(tx_cap).context("tx_cap")?,
                    weekly_cap_wei: eth(weekly_cap).context("weekly_cap")?,
                },
                RawChange::PayeeSetCap {
                    name,
                    tx_cap,
                    weekly_cap,
                } => {
                    if tx_cap.is_none() && weekly_cap.is_none() {
                        bail!("payee_set_cap changes neither cap");
                    }
                    ConfigChange::PayeeSetCap {
                        name: super::name(&name)?,
                        tx_cap_wei: cap_change(tx_cap).context("tx_cap")?,
                        weekly_cap_wei: cap_change(weekly_cap).context("weekly_cap")?,
                    }
                }
                RawChange::PayeeRemove { name } => ConfigChange::PayeeRemove {
                    name: super::name(&name)?,
                },
                RawChange::TagAdd { name } => ConfigChange::TagAdd {
                    name: super::name(&name)?,
                },
            })
            .with_context(|| format!("changes[{i}]"))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(ConfigRequest { changes })
}

#[cfg(test)]
mod tests {
    use alloy_primitives::{Address, U256};

    use crate::input::parse;
    use crate::types::{ConfigChange, Request};

    const A: &str = "0x0000000000000000000000000000000000000001";

    fn cfg(changes: &str) -> anyhow::Result<Vec<ConfigChange>> {
        match parse(&format!(r#"{{"intent":"config","changes":{changes}}}"#))? {
            Request::Config(c) => Ok(c.changes),
            _ => unreachable!(),
        }
    }

    #[test]
    fn parses_every_change() {
        let c = cfg(&format!(
            r#"[{{"change":"payee_add","name":"Vinay","address":"{A}","weekly_cap":"0.5"}},
                {{"change":"payee_set_cap","name":"bob","tx_cap":"none"}},
                {{"change":"payee_remove","name":"carol"}},
                {{"change":"tag_add","name":"rent"}}]"#
        ))
        .unwrap();
        assert_eq!(
            c[0],
            ConfigChange::PayeeAdd {
                name: "vinay".into(),
                address: Address::with_last_byte(1),
                tx_cap_wei: None,
                weekly_cap_wei: Some(U256::from(5u64) * U256::from(10u64).pow(U256::from(17u64))),
            }
        );
        assert_eq!(
            c[1],
            ConfigChange::PayeeSetCap {
                name: "bob".into(),
                tx_cap_wei: Some(None),
                weekly_cap_wei: None,
            }
        );
        assert_eq!(c.len(), 4);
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
