//! f010201. Cedar evaluation. Fails closed: any Cedar error stops the run.
//! The policy is compiled in, so changing a rule needs a rebuild.

use std::str::FromStr;

use anyhow::{Result, anyhow, bail};
use cedar_policy::{
    Authorizer, Context, Decision, Entities, EntityUid, PolicySet, Request, Schema, ValidationMode,
    Validator,
};
use serde_json::json;

use crate::caps::{amount_units, cap_units};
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
    // Gwei for ETH; a token's own units (scaled to at most 9 decimals) for a token, whose
    // caps are the payee's caps for that token (D136). The policy text is the same.
    let decimals = tx.token.map_or(18, |t| t.decimals);
    let mut attrs = serde_json::Map::new();
    if let Some(cap) = tx.tx_cap_wei {
        attrs.insert("txCapGwei".into(), json!(cap_units(cap, decimals)));
    }
    if let Some(cap) = tx.weekly_cap_wei {
        attrs.insert("weeklyCapGwei".into(), json!(cap_units(cap, decimals)));
    }
    let entities = Entities::from_json_value(
        json!([
            {"uid": {"type": "Wallet", "id": wallet}, "attrs": {}, "parents": []},
            {"uid": {"type": "Payee", "id": payee}, "attrs": attrs, "parents": []},
        ]),
        Some(&schema),
    )?;

    let action = EntityUid::from_str(r#"Action::"send""#)?;
    let context = Context::from_json_value(
        json!({
            "amountGwei": amount_units(tx.amount_wei, decimals)?,
            "weekTotalGwei": amount_units(tx.week_total_wei, decimals)?,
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
            token: None,
            amount_wei: gwei(amount),
            tx_cap_wei: tx_cap.map(gwei),
            weekly_cap_wei: weekly_cap.map(gwei),
            week_total_wei: gwei(week),
            cap_breaches: vec![],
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
    fn usdt_caps_are_compared_in_usdt_units() {
        let usdt = |amount: u64, week: u64, cap: Option<u64>, weekly: Option<u64>| ResolvedTx {
            token: Some(crate::token::Token {
                symbol: "USDT",
                decimals: 6,
                address: crate::token::ANVIL_USDT,
            }),
            amount_wei: U256::from(amount),
            week_total_wei: U256::from(week),
            tx_cap_wei: cap.map(U256::from),
            weekly_cap_wei: weekly.map(U256::from),
            ..tx(0, 0, None, None)
        };
        // 20 USDT under a 25 USDT cap: allowed (in gwei both would round to 0 and 1).
        assert!(allows(&usdt(20_000_000, 20_000_000, Some(25_000_000), None), false).unwrap());
        assert!(!allows(&usdt(25_000_001, 25_000_001, Some(25_000_000), None), false).unwrap());
        assert!(!allows(&usdt(5_000_000, 60_000_000, None, Some(50_000_000)), false).unwrap());
        assert!(allows(&usdt(5_000_000, 60_000_000, None, Some(50_000_000)), true).unwrap());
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
