//! The intents parsed into `Declared` (PIPELINE-OUTPUT section 3): `swap` (Parsed: validated
//! as strictly as a live intent, answered `unsupported`), and the Live `mandate`, `deposit`,
//! `tx_control`, `network`, `wallet`, `settings` and `preferences` (the `admin` ops before
//! D135), which the daemon runs from these fields.

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::types::Declared;

/// The longest cool-off for new payees (D207): a week.
pub const MAX_COOLOFF_HOURS: u64 = 168;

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
    #[serde(default)]
    target: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[allow(dead_code)]
    intent: String,
    action: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    #[allow(dead_code)]
    intent: String,
    #[serde(default)]
    batch_mode: Option<String>,
    #[serde(default)]
    recurring_method: Option<String>,
    #[serde(default)]
    watchdog: Option<bool>,
    #[serde(default)]
    speedup_limit: Option<String>,
    #[serde(default)]
    tor: Option<bool>,
    #[serde(default)]
    unsaved_payees: Option<String>,
    #[serde(default)]
    payee_cooloff_hours: Option<u64>,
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
                "rotate" => {
                    if r.deposit.is_some()
                        || r.gas.is_some()
                        || r.amount.is_some()
                        || r.sweep_gas.is_some()
                    {
                        bail!("rotate takes no other field");
                    }
                }
                other => bail!("action: {other:?} must be \"fund\", \"withdraw\" or \"rotate\""),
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
            let target = match (r.action.as_str(), r.target.as_deref()) {
                ("clear_pending", None) => None,
                ("clear_pending", Some(_)) => {
                    bail!("clear_pending takes no target: it goes through every pending payment")
                }
                ("speed_up" | "cancel", None) => bail!("{} needs a target", r.action),
                ("speed_up" | "cancel", Some(t)) => {
                    let t = t.trim().to_ascii_lowercase();
                    let hash = t.len() == 66
                        && t.starts_with("0x")
                        && t[2..].chars().all(|c| c.is_ascii_hexdigit());
                    if t != "stuck" && !hash {
                        bail!("target must be \"stuck\" or a 0x transaction hash");
                    }
                    Some(t)
                }
                (other, _) => {
                    bail!("action: {other:?} must be \"speed_up\", \"cancel\" or \"clear_pending\"")
                }
            };
            Declared::TxControl {
                action: r.action,
                target,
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
                ("calibrate", None, None) => {}
                ("calibrate", _, _) => bail!("calibrate takes neither rpc nor url"),
                (other, _, _) => bail!(
                    "action: {other:?} must be \"use\", \"add_rpc\", \"remove_rpc\" or \"calibrate\""
                ),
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
            // `lock`, `unlock` and `move_out` (D226), `add_ledger` (D227): only the wallet's
            // name comes from the request; the target of a move is picked on the engine's prompt.
            if !matches!(
                r.action.as_str(),
                "add" | "lock" | "unlock" | "move_out" | "add_ledger"
            ) {
                bail!(
                    "action: {:?} must be \"add\", \"lock\", \"unlock\", \"move_out\" or \"add_ledger\"",
                    r.action
                );
            }
            let name = super::name(&r.name).context("name")?;
            super::account(&name).context("name")?;
            Declared::Wallet {
                action: r.action,
                name,
            }
        }
        "settings" => {
            let r: Settings = serde_json::from_str(json)?;
            if !matches!(
                r.action.as_str(),
                "change_password" | "allow_reads" | "deny_reads" | "unflag"
            ) {
                bail!(
                    "action: {:?} must be \"change_password\", \"allow_reads\", \"deny_reads\" or \"unflag\"",
                    r.action
                );
            }
            Declared::Settings { action: r.action }
        }
        "preferences" => {
            let r: Preferences = serde_json::from_str(json)?;
            if r.batch_mode.is_none()
                && r.recurring_method.is_none()
                && r.watchdog.is_none()
                && r.speedup_limit.is_none()
                && r.tor.is_none()
                && r.unsaved_payees.is_none()
                && r.payee_cooloff_hours.is_none()
            {
                bail!(
                    "preferences needs at least one of batch_mode, recurring_method, watchdog, speedup_limit, tor, unsaved_payees, payee_cooloff_hours"
                );
            }
            let unsaved_payees = r
                .unsaved_payees
                .map(|m| {
                    let m = m.trim().to_ascii_lowercase();
                    crate::types::UnsavedRule::parse(&m)
                        .map(|_| m.clone())
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "unsaved_payees: {m:?} must be allow, password or block"
                            )
                        })
                })
                .transpose()?;
            if let Some(h) = r.payee_cooloff_hours.filter(|h| *h > MAX_COOLOFF_HOURS) {
                bail!("payee_cooloff_hours: {h} is more than {MAX_COOLOFF_HOURS} (a week)");
            }
            let speedup_limit = r
                .speedup_limit
                .map(|m| match m.trim().to_ascii_lowercase().as_str() {
                    m @ ("economy" | "normal" | "express") => Ok(m.to_string()),
                    _ => bail!("speedup_limit: {m:?} must be economy, normal or express"),
                })
                .transpose()?;
            let batch_mode = r
                .batch_mode
                .map(|m| match m.trim().to_ascii_uppercase().as_str() {
                    "ASK" => Ok("ask".to_string()),
                    m @ ("A" | "B" | "B.1" | "B.2") => Ok(m.to_string()),
                    _ => bail!("batch_mode: {m:?} must be A, B, B.1, B.2 or ask"),
                })
                .transpose()?;
            let recurring_method = r
                .recurring_method
                .map(|m| match m.trim().to_ascii_lowercase().as_str() {
                    m @ ("7702" | "batch_payer" | "ask") => Ok(m.to_string()),
                    _ => bail!("recurring_method: {m:?} must be 7702, batch_payer or ask"),
                })
                .transpose()?;
            Declared::Preferences {
                batch_mode,
                recurring_method,
                watchdog: r.watchdog,
                speedup_limit,
                tor: r.tor,
                unsaved_payees,
                payee_cooloff_hours: r.payee_cooloff_hours,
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

#[cfg(test)]
mod tests {
    use crate::input::parse;
    use crate::types::{Declared, Request};

    fn declared(body: &str) -> anyhow::Result<Declared> {
        match parse(&format!(r#"{{"requested_at":1,{body}}}"#))? {
            Request::Declared(d) => Ok(d),
            other => panic!("{other:?}"),
        }
    }

    fn refused(body: &str, why: &str) {
        let e = format!("{:#}", declared(body).unwrap_err());
        assert!(e.contains(why), "{body}: {e}");
    }

    #[test]
    fn the_former_admin_ops_parse_strictly() {
        assert_eq!(
            declared(r#""intent":"preferences","batch_mode":"b.1","recurring_method":"ASK""#)
                .unwrap(),
            Declared::Preferences {
                batch_mode: Some("B.1".into()),
                recurring_method: Some("ask".into()),
                watchdog: None,
                speedup_limit: None,
                tor: None,
                unsaved_payees: None,
                payee_cooloff_hours: None,
            }
        );
        assert_eq!(
            declared(r#""intent":"preferences","tor":false"#).unwrap(),
            Declared::Preferences {
                batch_mode: None,
                recurring_method: None,
                watchdog: None,
                speedup_limit: None,
                tor: Some(false),
                unsaved_payees: None,
                payee_cooloff_hours: None,
            }
        );
        // D206, D207.
        assert!(matches!(
            declared(r#""intent":"preferences","unsaved_payees":"Block","payee_cooloff_hours":24"#).unwrap(),
            Declared::Preferences { unsaved_payees: Some(r), payee_cooloff_hours: Some(24), .. } if r == "block"
        ));
        refused(
            r#""intent":"preferences","unsaved_payees":"maybe""#,
            "unsaved_payees",
        );
        refused(
            r#""intent":"preferences","payee_cooloff_hours":169"#,
            "payee_cooloff_hours",
        );
        refused(r#""intent":"preferences","batch_mode":"C""#, "batch_mode");
        refused(
            r#""intent":"preferences","speedup_limit":"turbo""#,
            "speedup_limit",
        );
        refused(
            r#""intent":"preferences","recurring_method":"x""#,
            "recurring_method",
        );
        refused(r#""intent":"settings","action":"set_password""#, "action");
        refused(
            r#""intent":"deposit","payer":"s","action":"rotate","gas":"1""#,
            "no other field",
        );
        refused(
            r#""intent":"network","action":"calibrate","network":"anvil","rpc":"local""#,
            "neither",
        );
        refused(
            r#""intent":"tx_control","action":"speed_up""#,
            "needs a target",
        );
        assert_eq!(
            declared(r#""intent":"tx_control","action":"cancel","target":" Stuck ""#).unwrap(),
            Declared::TxControl {
                action: "cancel".into(),
                target: Some("stuck".into()),
            }
        );
    }
}
