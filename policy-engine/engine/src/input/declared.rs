//! Intents whose shape is fixed but which the engine doesn't run yet (PIPELINE-OUTPUT
//! section 3, status Parsed): `swap`, `mandate`, `deposit`, `tx_control`, `network`. Each is
//! validated as strictly as a live intent, so the pipeline can emit it today and only the
//! engine changes when it goes live.

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::types::Declared;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Swap {
    #[allow(dead_code)]
    intent: String,
    payer: String,
    sell: String,
    buy: String,
    exact: String,
    amount: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mandate {
    #[allow(dead_code)]
    intent: String,
    payer: String,
    action: String,
    #[serde(default)]
    mandates: Option<Vec<String>>,
    #[serde(default)]
    pay_missed: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Deposit {
    #[allow(dead_code)]
    intent: String,
    payer: String,
    action: String,
    #[serde(default)]
    deposit: Option<String>,
    #[serde(default)]
    gas: Option<String>,
    #[serde(default)]
    amount: Option<String>,
    #[serde(default)]
    sweep_gas: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TxControl {
    #[allow(dead_code)]
    intent: String,
    action: String,
    target: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wallet {
    #[allow(dead_code)]
    intent: String,
    action: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Network {
    #[allow(dead_code)]
    intent: String,
    action: String,
    network: String,
    #[serde(default)]
    rpc: Option<String>,
    #[serde(default)]
    url: Option<String>,
}

pub fn parse(intent: &str, json: &str) -> Result<Declared> {
    Ok(match intent {
        "swap" => {
            let r: Swap = serde_json::from_str(json)?;
            let (sell, buy) = (
                super::asset(&r.sell).context("sell")?,
                super::asset(&r.buy).context("buy")?,
            );
            if sell == buy {
                bail!("sell and buy are both {sell}");
            }
            Declared::Swap {
                payer: super::name(&r.payer).context("payer")?,
                sell,
                buy,
                exact_sell: match r.exact.as_str() {
                    "sell" => true,
                    "buy" => false,
                    other => bail!("exact: {other:?} must be \"sell\" or \"buy\""),
                },
                amount: super::decimal(&r.amount).context("amount")?,
            }
        }
        "mandate" => {
            let r: Mandate = serde_json::from_str(json)?;
            let mandates = r.mandates.unwrap_or_default();
            match (r.action.as_str(), mandates.is_empty()) {
                ("revoke", true) => {}
                ("revoke", false) => {
                    bail!("revoke ends every mandate of the wallet; leave out mandates")
                }
                ("pause" | "resume" | "cancel", false) => {}
                ("pause" | "resume" | "cancel", true) => bail!("mandates is empty"),
                (other, _) => {
                    bail!(
                        "action: {other:?} must be \"pause\", \"resume\", \"cancel\" or \"revoke\""
                    )
                }
            }
            if r.pay_missed.is_some() && r.action != "resume" {
                bail!("pay_missed goes with action \"resume\" only");
            }
            for (i, m) in mandates.iter().enumerate() {
                mandate_ref(m).with_context(|| format!("mandates[{i}]"))?;
            }
            Declared::Mandate {
                payer: super::name(&r.payer).context("payer")?,
                action: r.action,
                mandates,
                pay_missed: r.pay_missed.unwrap_or(false),
            }
        }
        "deposit" => {
            let r: Deposit = serde_json::from_str(json)?;
            let dec = |s: &Option<String>, f: &str| {
                s.as_deref()
                    .map(super::decimal)
                    .transpose()
                    .with_context(|| f.to_string())
            };
            match r.action.as_str() {
                "fund" => {
                    if r.deposit.is_none() && r.gas.is_none() {
                        bail!("fund needs deposit and/or gas");
                    }
                    if r.amount.is_some() || r.sweep_gas.is_some() {
                        bail!("amount and sweep_gas go with action \"withdraw\"");
                    }
                }
                "withdraw" => {
                    if r.deposit.is_some() || r.gas.is_some() {
                        bail!("deposit and gas go with action \"fund\"");
                    }
                    match r.amount.as_deref() {
                        Some("all") => {}
                        Some(a) => {
                            super::decimal(a).context("amount")?;
                        }
                        None => bail!("withdraw needs amount (a decimal or \"all\")"),
                    }
                }
                other => bail!("action: {other:?} must be \"fund\" or \"withdraw\""),
            }
            Declared::Deposit {
                payer: super::name(&r.payer).context("payer")?,
                deposit: dec(&r.deposit, "deposit")?,
                gas: dec(&r.gas, "gas")?,
                amount: r.amount,
                sweep_gas: r.sweep_gas.unwrap_or(false),
                action: r.action,
            }
        }
        "tx_control" => {
            let r: TxControl = serde_json::from_str(json)?;
            if !matches!(r.action.as_str(), "speed_up" | "cancel") {
                bail!("action: {:?} must be \"speed_up\" or \"cancel\"", r.action);
            }
            let t = r.target.trim();
            let hash = t.len() == 66
                && t.starts_with("0x")
                && t[2..].chars().all(|c| c.is_ascii_hexdigit());
            if t != "stuck" && !hash {
                bail!("target must be \"stuck\" or a 0x transaction hash");
            }
            Declared::TxControl {
                action: r.action,
                target: t.to_ascii_lowercase(),
            }
        }
        "network" => {
            let r: Network = serde_json::from_str(json)?;
            let rpc = r
                .rpc
                .as_deref()
                .map(super::name)
                .transpose()
                .context("rpc")?;
            match (r.action.as_str(), &rpc, &r.url) {
                ("use", _, None) => {}
                ("add_rpc", Some(_), Some(u))
                    if u.starts_with("https://") || u.starts_with("http://") => {}
                ("add_rpc", _, _) => bail!("add_rpc needs rpc (a name) and an http(s) url"),
                ("remove_rpc", Some(_), None) => {}
                ("remove_rpc", _, _) => bail!("remove_rpc needs rpc and no url"),
                ("use", _, Some(_)) => bail!("url goes with action \"add_rpc\" only"),
                (other, _, _) => {
                    bail!("action: {other:?} must be \"use\", \"add_rpc\" or \"remove_rpc\"")
                }
            }
            Declared::Network {
                action: r.action,
                network: super::name(&r.network).context("network")?,
                rpc,
                url: r.url,
            }
        }
        "wallet" => {
            let r: Wallet = serde_json::from_str(json)?;
            if !matches!(r.action.as_str(), "add" | "create") {
                bail!("action: {:?} must be \"add\" or \"create\"", r.action);
            }
            let name = super::name(&r.name).context("name")?;
            super::account(&name).context("name")?;
            Declared::Wallet {
                action: r.action,
                name,
            }
        }
        other => bail!("unknown intent {other:?}"),
    })
}

/// A mandate named by its payee (as a payment names one) or by `#<id>` the user typed.
fn mandate_ref(s: &str) -> Result<()> {
    match s.trim().strip_prefix('#') {
        Some(id) if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => Ok(()),
        Some(_) => bail!("{s:?}: a mandate id is # followed by digits"),
        None => super::payee(s).map(|_| ()),
    }
}
