//! f010201. Cedar evaluation. Fails closed: any Cedar error stops the run.
//! The policy is compiled in, so changing a rule needs a rebuild.

use std::str::FromStr;

use anyhow::{Result, anyhow, bail};
use cedar_policy::{
    Authorizer, Context, Decision, Entities, EntityUid, PolicySet, Request, Schema, ValidationMode,
    Validator,
};
use serde_json::json;

use crate::caps::{cedar_amount, cedar_cap};
use crate::types::Asset;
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
    // Only the caps of the asset being paid (D140); the policy reads the ones that match.
    let (tx_attr, weekly_attr) = match tx.asset {
        Asset::Eth => ("txCapGwei", "weeklyCapGwei"),
        Asset::Token(t) if t.symbol == "USDC" => ("usdcTxCap", "usdcWeeklyCap"),
        Asset::Token(t) if t.symbol == "USDT" => ("usdtTxCap", "usdtWeeklyCap"),
        Asset::Token(t) => bail!("no policy for {} (treated as a denial)", t.symbol),
    };
    let mut attrs = serde_json::Map::new();
    if let Some(cap) = tx.tx_cap_wei {
        attrs.insert(tx_attr.into(), json!(cedar_cap(tx.asset, cap)));
    }
    if let Some(cap) = tx.weekly_cap_wei {
        attrs.insert(weekly_attr.into(), json!(cedar_cap(tx.asset, cap)));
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
            "asset": tx.asset.symbol(),
            "amount": cedar_amount(tx.asset, tx.amount_wei)?,
            "weekTotal": cedar_amount(tx.asset, tx.week_total_wei)?,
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
            asset: Asset::Eth,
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
    fn one_wei_over_is_denied() {
        let mut t = tx(5, 5, Some(5), None);
        t.amount_wei += U256::from(1u64);
        assert!(!allows(&t, false).unwrap());
    }

    /// D140: USDC is compared in its own unit against its own caps; ETH caps don't apply.
    #[test]
    fn usdc_has_its_own_caps() {
        let usdc = |amount: u64, week: u64, tx_cap: Option<u64>, weekly: Option<u64>| {
            let mut t = tx(0, 0, None, None);
            t.asset = Asset::Token(&crate::types::USDC);
            t.amount_wei = U256::from(amount);
            t.week_total_wei = U256::from(week);
            t.tx_cap_wei = tx_cap.map(U256::from);
            t.weekly_cap_wei = weekly.map(U256::from);
            t
        };
        // 10 USDC under a 10 USDC cap: allowed exactly; one unit more is not.
        assert!(allows(&usdc(10_000_000, 10_000_000, Some(10_000_000), None), false).unwrap());
        assert!(!allows(&usdc(10_000_001, 10_000_001, Some(10_000_000), None), false).unwrap());
        assert!(!allows(&usdc(1, 20_000_001, None, Some(20_000_000)), false).unwrap());
        assert!(allows(&usdc(10_000_001, 10_000_001, Some(10_000_000), None), true).unwrap());
    }

    /// D141: USDT is compared against the USDT caps only, never the USDC or ETH ones.
    #[test]
    fn usdt_has_its_own_caps() {
        let usdt = |amount: u64, week: u64, tx_cap: Option<u64>, weekly: Option<u64>| {
            let mut t = tx(0, 0, None, None);
            t.asset = Asset::Token(&crate::types::USDT);
            t.amount_wei = U256::from(amount);
            t.week_total_wei = U256::from(week);
            t.tx_cap_wei = tx_cap.map(U256::from);
            t.weekly_cap_wei = weekly.map(U256::from);
            t
        };
        // 20 USDT under a 25 USDT cap; one unit over is denied; the weekly cap holds too.
        assert!(allows(&usdt(20_000_000, 20_000_000, Some(25_000_000), None), false).unwrap());
        assert!(!allows(&usdt(25_000_001, 25_000_001, Some(25_000_000), None), false).unwrap());
        assert!(!allows(&usdt(5_000_000, 60_000_000, None, Some(50_000_000)), false).unwrap());
        assert!(allows(&usdt(5_000_000, 60_000_000, None, Some(50_000_000)), true).unwrap());
    }

    #[test]
    fn evaluation_error_is_not_an_allow() {
        // Long overflow inside the permit: Cedar would skip the policy; we must stop instead.
        let bad = r#"permit (principal, action == Action::"send", resource)
            when { context.amount + 9223372036854775807 > 0 };"#;
        let err = decide(bad, &tx(5, 5, None, None), false).unwrap_err();
        assert!(err.to_string().contains("evaluation error"), "{err}");
    }
}
