//! f010201. Cedar evaluation. Fails closed: any Cedar error stops the run.
//! The policy is compiled in, so changing a rule needs a rebuild.

use std::str::FromStr;

use anyhow::{Result, anyhow, bail};
use cedar_policy::{
    Authorizer, Context, Decision, Entities, EntityUid, PolicySet, Request, Schema, ValidationMode,
    Validator,
};
use serde_json::json;

use crate::caps::{amount_gwei, cap_gwei};
use crate::types::ResolvedTx;

const SCHEMA: &str = include_str!("../../policy/schema.cedarschema");
const POLICY: &str = include_str!("../../policy/policy.cedar");

pub fn allows(tx: &ResolvedTx, password_verified: bool) -> Result<bool> {
    decide(POLICY, tx, password_verified)
}

fn decide(policy_src: &str, tx: &ResolvedTx, password_verified: bool) -> Result<bool> {
    let (schema, _) = Schema::from_cedarschema_str(SCHEMA)?;
    let policies = PolicySet::from_str(policy_src).map_err(|e| anyhow!("policy: {e}"))?;
    let validation = Validator::new(schema.clone()).validate(&policies, ValidationMode::Strict);
    if !validation.validation_passed() {
        bail!("policy failed validation: {validation}");
    }

    let wallet = format!("{:#x}", tx.payer_address);
    let payee = format!("{:#x}", tx.payee_address);
    let mut wallet_attrs = serde_json::Map::new();
    if let Some(cap) = tx.wallet_tx_cap_wei {
        wallet_attrs.insert("txCapGwei".into(), json!(cap_gwei(cap)));
    }
    if let Some(cap) = tx.wallet_weekly_cap_wei {
        wallet_attrs.insert("weeklyCapGwei".into(), json!(cap_gwei(cap)));
    }
    let mut attrs = serde_json::Map::new();
    if let Some(cap) = tx.tx_cap_wei {
        attrs.insert("txCapGwei".into(), json!(cap_gwei(cap)));
    }
    if let Some(cap) = tx.weekly_cap_wei {
        attrs.insert("weeklyCapGwei".into(), json!(cap_gwei(cap)));
    }
    let entities = Entities::from_json_value(
        json!([
            {"uid": {"type": "Wallet", "id": wallet}, "attrs": wallet_attrs, "parents": []},
            {"uid": {"type": "Payee", "id": payee}, "attrs": attrs, "parents": []},
        ]),
        Some(&schema),
    )?;

    let action = EntityUid::from_str(r#"Action::"send""#)?;
    let context = Context::from_json_value(
        json!({
            "amountGwei": amount_gwei(tx.amount_wei)?,
            "weekTotalGwei": amount_gwei(tx.week_total_wei)?,
            "walletWeekTotalGwei": amount_gwei(tx.wallet_week_total_wei)?,
            "passwordVerified": password_verified,
        }),
        Some((&schema, &action)),
    )?;
    let request = Request::new(
        EntityUid::from_str(&format!(r#"Wallet::"{wallet}""#))?,
        action,
        EntityUid::from_str(&format!(r#"Payee::"{payee}""#))?,
        context,
        Some(&schema),
    )?;

    let response = Authorizer::new().is_authorized(&request, &policies, &entities);
    if let Some(err) = response.diagnostics().errors().next() {
        bail!("policy evaluation error (treated as a denial): {err}");
    }
    Ok(response.decision() == Decision::Allow)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use alloy_primitives::{Address, U256};

    pub fn tx(amount: u64, week: u64, tx_cap: Option<u64>, weekly_cap: Option<u64>) -> ResolvedTx {
        let gwei = |g: u64| U256::from(g) * U256::from(1_000_000_000u64);
        ResolvedTx {
            payer_name: "savings".into(),
            payer_address: Address::repeat_byte(1),
            keystore_account: "savings".into(),
            payee_name: Some("alice".into()),
            payee_address: Address::repeat_byte(2),
            payee_known: true,
            amount_wei: gwei(amount),
            tx_cap_wei: tx_cap.map(gwei),
            weekly_cap_wei: weekly_cap.map(gwei),
            week_total_wei: gwei(week),
            token: None,
            cap_breaches: vec![],
            wallet_tx_cap_wei: None,
            wallet_weekly_cap_wei: None,
            wallet_week_total_wei: U256::ZERO,
        }
    }

    #[test]
    fn caps() {
        assert!(allows(&tx(5, 5, None, None), false).unwrap(), "no caps");
        assert!(
            allows(&tx(5, 9, Some(5), Some(9)), false).unwrap(),
            "exactly at caps"
        );
        assert!(
            !allows(&tx(6, 6, Some(5), None), false).unwrap(),
            "over per-tx"
        );
        assert!(
            !allows(&tx(1, 10, Some(5), Some(9)), false).unwrap(),
            "over weekly"
        );
        assert!(
            allows(&tx(6, 10, Some(5), Some(9)), true).unwrap(),
            "password override"
        );
    }

    #[test]
    fn wallet_caps() {
        let gwei = |g: u64| U256::from(g) * U256::from(1_000_000_000u64);
        let with = |amount, wallet_week, tx_cap: Option<u64>, weekly: Option<u64>| {
            let mut t = tx(amount, amount, None, None);
            t.wallet_tx_cap_wei = tx_cap.map(gwei);
            t.wallet_weekly_cap_wei = weekly.map(gwei);
            t.wallet_week_total_wei = gwei(wallet_week);
            t
        };
        assert!(
            allows(&with(5, 9, Some(5), Some(9)), false).unwrap(),
            "at both"
        );
        assert!(
            !allows(&with(6, 6, Some(5), None), false).unwrap(),
            "over per-payment"
        );
        assert!(
            !allows(&with(1, 10, None, Some(9)), false).unwrap(),
            "over weekly"
        );
        assert!(
            allows(&with(6, 10, Some(5), Some(9)), true).unwrap(),
            "password"
        );
        // A payee cap that holds doesn't hide a wallet cap that doesn't.
        let mut t = with(6, 6, Some(5), None);
        t.tx_cap_wei = Some(gwei(100));
        assert!(!allows(&t, false).unwrap());
        assert_eq!(crate::caps::breaches(&t).len(), 1);
    }

    #[test]
    fn one_wei_over_is_denied() {
        let mut t = tx(5, 5, Some(5), None);
        t.amount_wei += U256::from(1u64);
        assert!(!allows(&t, false).unwrap());
    }

    #[test]
    fn evaluation_error_is_not_an_allow() {
        // Long overflow inside the permit: Cedar would skip the policy; we must stop instead.
        let bad = r#"permit (principal, action == Action::"send", resource)
            when { context.amountGwei + 9223372036854775807 > 0 };"#;
        let err = decide(bad, &tx(5, 5, None, None), false).unwrap_err();
        assert!(err.to_string().contains("evaluation error"), "{err}");
    }
}
