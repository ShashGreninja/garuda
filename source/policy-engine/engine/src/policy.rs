//! development. Cedar evaluation. Fails closed: any Cedar error stops the run.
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

/// The policy's hash (D204): SHA-256 of the compiled-in policy and schema, in that order. The
/// card names it, every decision records it, and `query policy` shows the text it is of.
pub fn sha256() -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(POLICY.as_bytes());
    h.update(SCHEMA.as_bytes());
    alloy_primitives::hex::encode(h.finalize())
}

/// The card's engine-written line naming the policy that checked it (D204).
pub fn card_line() -> String {
    format!(
        "Checked by policy {} (query policy shows it).",
        &sha256()[..12]
    )
}

/// A recorded decision in one sentence, for `query tx` (D204).
pub fn decision_line(d: &crate::storage::DecisionRow) -> String {
    let policy = d.policy_sha256.get(..12).unwrap_or(&d.policy_sha256);
    let how = match (d.allowed, d.password_verified) {
        (true, false) => "allowed".to_string(),
        (true, true) => format!(
            "allowed with the policy password past {}",
            d.rules.join(", ")
        ),
        (false, _) => format!("denied by {}", d.rules.join(", ")),
    };
    format!("Policy {policy}: {how}")
}

/// The policy text and schema the engine enforces, as compiled in (`query policy`, D204).
pub fn source() -> (&'static str, &'static str) {
    (POLICY, SCHEMA)
}

/// One Cedar decision (D204): whether it allows, and the `@id`s of the rules that decided it
/// (the forbids that matched for a denial, `send` for an allow).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub allowed: bool,
    pub rules: Vec<String>,
}

impl Verdict {
    /// The rules no password overrides: an unknown asset, an unsaved payee the user blocks.
    pub fn final_denial(&self) -> Option<&str> {
        (!self.allowed)
            .then(|| {
                self.rules
                    .iter()
                    .find(|r| NEVER_OVERRIDDEN.contains(&r.as_str()))
            })
            .flatten()
            .map(String::as_str)
    }
}

/// Rules the policy password can't get past (the policy doesn't check `passwordVerified`).
pub const NEVER_OVERRIDDEN: [&str; 4] = [
    "unknown-asset",
    "unsaved-blocked",
    "simulation-mismatch",
    "wallet-locked",
];

/// Where a request's simulation stands, for the policy's `simulation` context (D223).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Simulation {
    /// Not simulated yet: before the transactions are built.
    Pending,
    Matched,
    Mismatch,
    /// The node can't simulate; the card says so.
    Unavailable,
}

impl Simulation {
    pub fn name(self) -> &'static str {
        match self {
            Simulation::Pending => "pending",
            Simulation::Matched => "matched",
            Simulation::Mismatch => "mismatch",
            Simulation::Unavailable => "unavailable",
        }
    }
}

pub fn allows(tx: &ResolvedTx, password_verified: bool) -> Result<bool> {
    evaluate(tx, password_verified).map(|v| v.allowed)
}

pub fn evaluate(tx: &ResolvedTx, password_verified: bool) -> Result<Verdict> {
    evaluate_with(tx, password_verified, Facts::default())
}

/// What the engine knows about a request besides the payment itself, for the policy's
/// context: its simulation (D223) and whether the paying wallet is locked (D226).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    pub simulation: Simulation,
    pub wallet_locked: bool,
}

impl Default for Facts {
    fn default() -> Self {
        Facts {
            simulation: Simulation::Pending,
            wallet_locked: false,
        }
    }
}

/// [`evaluate`] once the request has been simulated (D223).
pub fn evaluate_simulated(
    tx: &ResolvedTx,
    password_verified: bool,
    simulation: Simulation,
) -> Result<Verdict> {
    evaluate_with(
        tx,
        password_verified,
        Facts {
            simulation,
            ..Facts::default()
        },
    )
}

/// [`evaluate`] with everything the engine knows about the request.
pub fn evaluate_with(tx: &ResolvedTx, password_verified: bool, facts: Facts) -> Result<Verdict> {
    let mut span = telemetry::Span::start("engine.cedar");
    let r = decide(POLICY, tx, password_verified, facts);
    // An evaluation error is a denial (fail closed); it is counted apart so it shows.
    let decision = match &r {
        Ok(v) if v.allowed => "allow",
        Ok(_) => "deny",
        Err(_) => "error",
    };
    span.set("cedar.decision", decision);
    if decision == "error" {
        span.fail();
    }
    telemetry::count("ef_engine_cedar_decisions_total", &[("decision", decision)]);
    r
}

/// The Cedar attribute names of an asset's caps (D187), the same on a Wallet and a Payee.
fn cap_attrs(asset: Asset) -> Result<(&'static str, &'static str)> {
    Ok(match asset {
        Asset::Eth => ("txCapGwei", "weeklyCapGwei"),
        Asset::Token(t) if t.symbol == "USDC" => ("usdcTxCap", "usdcWeeklyCap"),
        Asset::Token(t) if t.symbol == "USDT" => ("usdtTxCap", "usdtWeeklyCap"),
        Asset::Token(t) => bail!("no policy for {} (treated as a denial)", t.symbol),
    })
}

fn caps_json(
    asset: Asset,
    tx_cap: Option<alloy_primitives::U256>,
    weekly_cap: Option<alloy_primitives::U256>,
) -> Result<serde_json::Map<String, serde_json::Value>> {
    let (tx_attr, weekly_attr) = cap_attrs(asset)?;
    let mut attrs = serde_json::Map::new();
    if let Some(cap) = tx_cap {
        attrs.insert(tx_attr.into(), json!(cedar_cap(asset, cap)));
    }
    if let Some(cap) = weekly_cap {
        attrs.insert(weekly_attr.into(), json!(cedar_cap(asset, cap)));
    }
    Ok(attrs)
}

fn long(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn decide(
    policy_src: &str,
    tx: &ResolvedTx,
    password_verified: bool,
    facts: Facts,
) -> Result<Verdict> {
    let (schema, _) = Schema::from_cedarschema_str(SCHEMA)?;
    let policies = PolicySet::from_str(policy_src).map_err(|e| anyhow!("policy: {e}"))?;
    let validation = Validator::new(schema.clone()).validate(&policies, ValidationMode::Strict);
    if !validation.validation_passed() {
        bail!("policy failed validation: {validation}");
    }

    let wallet = format!("{:#x}", tx.payer_address);
    let payee = format!("{:#x}", tx.payee_address);
    let p = &tx.policy;
    // Only the caps of the asset being paid (D187); the policy reads the ones that match.
    let wallet_attrs = caps_json(tx.asset, p.wallet_tx_cap_wei, p.wallet_weekly_cap_wei)?;
    let mut payee_attrs = caps_json(tx.asset, tx.tx_cap_wei, tx.weekly_cap_wei)?;
    payee_attrs.insert("saved".into(), json!(tx.payee_known));
    let entities = Entities::from_json_value(
        json!([
            {"uid": {"type": "Wallet", "id": wallet}, "attrs": wallet_attrs, "parents": []},
            {"uid": {"type": "Payee", "id": payee}, "attrs": payee_attrs, "parents": []},
        ]),
        Some(&schema),
    )?;

    let action = EntityUid::from_str(r#"Action::"send""#)?;
    // A payee saved before D207, or not saved, has no age: the largest Long, never cooling off.
    let age = p
        .payee_added_at
        .map_or(i64::MAX, |at| long(p.now.saturating_sub(at)));
    let context = Context::from_json_value(
        json!({
            "asset": tx.asset.symbol(),
            "amount": cedar_amount(tx.asset, tx.amount_wei)?,
            "weekTotal": cedar_amount(tx.asset, tx.week_total_wei)?,
            "walletWeekTotal": cedar_amount(tx.asset, p.wallet_week_total_wei.max(tx.amount_wei))?,
            "unsavedRule": p.unsaved_rule.name(),
            "payeeAgeSecs": age,
            "cooloffSecs": long(p.cooloff_secs),
            "passwordVerified": password_verified,
            "simulation": facts.simulation.name(),
            "walletLocked": facts.wallet_locked,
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
    let mut rules: Vec<String> = response
        .diagnostics()
        .reason()
        .map(|id| {
            policies
                .annotation(id, "id")
                .map_or_else(|| id.to_string(), str::to_string)
        })
        .collect();
    rules.sort();
    Ok(Verdict {
        allowed: response.decision() == Decision::Allow,
        rules,
    })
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
            policy: Default::default(),
            overrides: vec![],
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

    /// D187: USDC is compared in its own unit against its own caps; ETH caps don't apply.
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

    /// D188: USDT is compared against the USDT caps only, never the USDC or ETH ones.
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

    fn rules(t: &ResolvedTx, pw: bool) -> (bool, Vec<String>) {
        let v = evaluate(t, pw).unwrap();
        (v.allowed, v.rules)
    }

    // regression: D204
    #[test]
    fn a_denial_names_the_rules_that_made_it() {
        assert_eq!(
            rules(&tx(5, 5, None, None), false),
            (true, vec!["send".into()])
        );
        assert_eq!(
            rules(&tx(6, 6, Some(5), None), false),
            (false, vec!["payee-tx-cap-eth".into()])
        );
        assert_eq!(
            rules(&tx(6, 10, Some(5), Some(9)), false),
            (
                false,
                vec!["payee-tx-cap-eth".into(), "payee-weekly-cap-eth".into()]
            )
        );
        assert_eq!(
            rules(&tx(6, 10, Some(5), Some(9)), true),
            (true, vec!["send".into()])
        );
        let h = sha256();
        assert_eq!((h.len(), h.clone()), (64, sha256()), "stable, hex");
        assert!(card_line().contains(&h[..12]));
    }

    // regression: D205
    #[test]
    fn a_wallet_limit_counts_every_payee_and_the_password_overrides_it() {
        let gwei = |g: u64| U256::from(g) * U256::from(1_000_000_000u64);
        let mut t = tx(5, 5, None, None);
        t.payee_known = false; // a one-off address: no payee cap, still the wallet's limit
        t.policy.wallet_weekly_cap_wei = Some(gwei(10));
        t.policy.wallet_week_total_wei = gwei(10);
        assert!(allows(&t, false).unwrap(), "exactly at the limit");
        t.policy.wallet_week_total_wei = gwei(11);
        assert_eq!(
            rules(&t, false),
            (false, vec!["wallet-weekly-cap-eth".into()])
        );
        assert!(allows(&t, true).unwrap());
        t.policy.wallet_tx_cap_wei = Some(gwei(4));
        assert_eq!(
            rules(&t, false).1,
            vec![
                "wallet-tx-cap-eth".to_string(),
                "wallet-weekly-cap-eth".into()
            ]
        );
        let b: Vec<_> = crate::caps::breaches(&t)
            .into_iter()
            .map(|b| b.kind)
            .collect();
        // The inputs carry the limits of the payment's asset: a wallet with ETH limits only
        // has none for USDC, so a USDC payment isn't held by them.
        let mut usdc = t.clone();
        usdc.asset = Asset::Token(&crate::types::USDC);
        usdc.policy.wallet_tx_cap_wei = None;
        usdc.policy.wallet_weekly_cap_wei = None;
        assert!(allows(&usdc, false).unwrap());
        assert_eq!(
            b,
            vec![
                crate::types::CapKind::WalletPerTx,
                crate::types::CapKind::WalletWeekly
            ]
        );
    }

    // regression: D206
    #[test]
    fn the_rule_for_unsaved_payees() {
        use crate::types::UnsavedRule;
        let mut t = tx(5, 5, None, None);
        t.payee_known = false;
        assert!(allows(&t, false).unwrap(), "allow: as before");
        t.policy.unsaved_rule = UnsavedRule::Password;
        assert_eq!(
            rules(&t, false),
            (false, vec!["unsaved-needs-password".into()])
        );
        assert!(allows(&t, true).unwrap());
        t.policy.unsaved_rule = UnsavedRule::Block;
        let v = evaluate(&t, true).unwrap();
        assert!(
            !v.allowed && v.final_denial() == Some("unsaved-blocked"),
            "no password gets past it"
        );
        // A saved payee is never touched by the rule.
        t.payee_known = true;
        assert!(allows(&t, false).unwrap());
    }

    // regression: D207
    #[test]
    fn a_new_payee_inside_the_cool_off_needs_the_password() {
        let mut t = tx(5, 5, None, None);
        t.policy.now = 100_000;
        t.policy.payee_added_at = Some(100_000 - 600);
        t.policy.cooloff_secs = 0;
        assert!(allows(&t, false).unwrap(), "off");
        t.policy.cooloff_secs = 3_600;
        assert_eq!(rules(&t, false), (false, vec!["payee-cooling-off".into()]));
        assert!(allows(&t, true).unwrap());
        t.policy.payee_added_at = Some(100_000 - 3_600);
        assert!(
            allows(&t, false).unwrap(),
            "exactly the cool-off has passed"
        );
        t.policy.payee_added_at = None;
        assert!(
            allows(&t, false).unwrap(),
            "saved before D207: never cooling off"
        );
    }

    #[test]
    fn evaluation_error_is_not_an_allow() {
        // Long overflow inside the permit: Cedar would skip the policy; we must stop instead.
        let bad = r#"permit (principal, action == Action::"send", resource)
            when { context.amount + 9223372036854775807 > 0 };"#;
        let err = decide(bad, &tx(5, 5, None, None), false, Facts::default()).unwrap_err();
        assert!(err.to_string().contains("evaluation error"), "{err}");
    }

    // regression: D226
    #[test]
    fn a_locked_wallet_pays_nothing_even_with_the_password() {
        let t = tx(5, 5, None, None);
        let locked = Facts {
            wallet_locked: true,
            ..Facts::default()
        };
        for password in [false, true] {
            let v = evaluate_with(&t, password, locked).unwrap();
            assert!(!v.allowed);
            assert_eq!(v.final_denial(), Some("wallet-locked"));
        }
        assert!(evaluate_with(&t, false, Facts::default()).unwrap().allowed);
    }

    // regression: D223
    #[test]
    fn a_simulation_that_doesnt_match_is_denied_even_with_the_password() {
        let t = tx(5, 5, None, None);
        for s in [
            Simulation::Pending,
            Simulation::Matched,
            Simulation::Unavailable,
        ] {
            assert!(evaluate_simulated(&t, false, s).unwrap().allowed, "{s:?}");
        }
        for password in [false, true] {
            let v = evaluate_simulated(&t, password, Simulation::Mismatch).unwrap();
            assert!(!v.allowed);
            assert_eq!(v.final_denial(), Some("simulation-mismatch"));
        }
    }

    // The cap boundary: mutation testing found caps.rs `>` could become `>=` unnoticed.
    #[test]
    fn a_payment_exactly_at_a_cap_is_within_it_and_one_wei_more_is_over() {
        use crate::types::CapKind;
        // Exactly at the per-payment cap and exactly at the weekly cap: no breach, allowed.
        let at = tx(50, 100, Some(50), Some(100));
        assert!(crate::caps::breaches(&at).is_empty());
        assert!(allows(&at, false).unwrap());

        // One wei over each cap: that cap is breached, and Cedar refuses without the password.
        let mut over_tx = at.clone();
        over_tx.amount_wei += U256::from(1u64);
        let b = crate::caps::breaches(&over_tx);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].kind, CapKind::PerTx);
        assert!(!allows(&over_tx, false).unwrap());

        let mut over_week = at.clone();
        over_week.week_total_wei += U256::from(1u64);
        let b = crate::caps::breaches(&over_week);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].kind, CapKind::Weekly);
        assert!(!allows(&over_week, false).unwrap());
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]
        /// Without the password Cedar never allows a payment over either cap, to the wei,
        /// and with whole-gwei values it allows every one within both (rounding only denies).
        #[test]
        fn no_allow_over_a_cap(
            amount in 1u128..30_000_000_000_000_000_000,
            week_extra in 0u128..30_000_000_000_000_000_000,
            tx_cap in proptest::option::of(0u128..30_000_000_000_000_000_000),
            weekly_cap in proptest::option::of(0u128..30_000_000_000_000_000_000),
            whole_gwei in proptest::bool::ANY,
        ) {
            let w = |x: u128| U256::from(if whole_gwei { x / 1_000_000_000 * 1_000_000_000 } else { x });
            let mut t = tx(0, 0, None, None);
            t.amount_wei = w(amount);
            t.week_total_wei = t.amount_wei + w(week_extra);
            t.tx_cap_wei = tx_cap.map(w);
            t.weekly_cap_wei = weekly_cap.map(w);
            let within = t.tx_cap_wei.is_none_or(|c| t.amount_wei <= c)
                && t.weekly_cap_wei.is_none_or(|c| t.week_total_wei <= c);
            let allowed = allows(&t, false).unwrap();
            proptest::prop_assert!(!allowed || within);
            if whole_gwei {
                proptest::prop_assert_eq!(allowed, within);
            }
            proptest::prop_assert_eq!(crate::caps::breaches(&t).is_empty(), within);
        }
    }
}
