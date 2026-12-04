//! tier: integration
//! blocks: PE-POLICY
//!
//! Proofs about `policy/policy.cedar` (policy-engine D208), for every request its schema admits,
//! with Cedar's symbolic compiler and cvc5. Each property is a Cedar policy; `implies(ours, p)`
//! is "whatever ours allows, p allows". Needs cvc5 1.3.1 (`$CVC5` or on PATH): without it the
//! tests say so and pass, unless `TEST_REQUIRE_TOOLS=1` (CI).

use policy_verify::{
    always_denies, implies, never_errors, policies, policy_file, solver_available,
};

fn ours() -> cedar_policy::PolicySet {
    policies(&policy_file("policy.cedar"))
}

fn ready() -> bool {
    if solver_available() {
        return true;
    }
    assert!(
        std::env::var("TEST_REQUIRE_TOOLS").as_deref() != Ok("1"),
        "cvc5 is missing (set CVC5 to a cvc5 1.3.1 executable)"
    );
    eprintln!("cvc5 not found: the policy proofs were not run");
    false
}

async fn holds(name: &str, property: &str) {
    let p = policies(property);
    if let Some(cex) = implies(&ours(), &p).await {
        panic!("{name} does not hold; the policy allows this request:\n{cex:?}");
    }
}

/// A forbid that errored would be skipped by Cedar: no request may make any rule error.
// regression: D208
#[tokio::test]
async fn no_request_makes_any_rule_error() {
    if !ready() {
        return;
    }
    let bad = never_errors(&ours()).await;
    assert!(bad.is_empty(), "rules that can error: {bad:?}");
}

/// The policy isn't vacuous: something is allowed, so the "never allows" proofs mean something.
#[tokio::test]
async fn the_policy_allows_something() {
    if !ready() {
        return;
    }
    assert!(!always_denies(&ours()).await);
}

/// No payment over a payee's cap, or a wallet's limit, is allowed without the policy password:
/// for every asset, both kinds, any amounts and totals.
// regression: D204 D205
#[tokio::test]
async fn nothing_over_a_cap_or_limit_without_the_password() {
    if !ready() {
        return;
    }
    let assets = [
        ("ETH", "txCapGwei", "weeklyCapGwei"),
        ("USDC", "usdcTxCap", "usdcWeeklyCap"),
        ("USDT", "usdtTxCap", "usdtWeeklyCap"),
    ];
    for (asset, tx, weekly) in assets {
        for (who, var, total) in [
            ("resource", tx, "amount"),
            ("resource", weekly, "weekTotal"),
            ("principal", tx, "amount"),
            ("principal", weekly, "walletWeekTotal"),
        ] {
            let property = format!(
                r#"permit (principal, action == Action::"send", resource)
                when {{ context.passwordVerified || context.asset != "{asset}" ||
                        (if {who} has {var} then context.{total} <= {who}.{var} else true) }};"#
            );
            holds(&format!("{who}.{var} on {asset}"), &property).await;
        }
    }
}

/// Only the pinned assets are ever allowed, password or not.
// regression: D204
#[tokio::test]
async fn only_eth_usdc_and_usdt() {
    if !ready() {
        return;
    }
    holds(
        "only pinned assets",
        r#"permit (principal, action == Action::"send", resource)
        when { context.asset == "ETH" || context.asset == "USDC" || context.asset == "USDT" };"#,
    )
    .await;
}

/// "block" is never overridden; "password" needs it; a payee in its cool-off needs it.
// regression: D206 D207
#[tokio::test]
async fn the_rules_for_unsaved_and_new_payees_hold() {
    if !ready() {
        return;
    }
    holds(
        "block is final",
        r#"permit (principal, action == Action::"send", resource)
        when { resource.saved || context.unsavedRule != "block" };"#,
    )
    .await;
    holds(
        "password rule",
        r#"permit (principal, action == Action::"send", resource)
        when { resource.saved || context.unsavedRule != "password" || context.passwordVerified };"#,
    )
    .await;
    holds(
        "cool-off",
        r#"permit (principal, action == Action::"send", resource)
        when { !resource.saved || context.payeeAgeSecs >= context.cooloffSecs || context.passwordVerified };"#,
    )
    .await;
}

/// Nothing is ever paid from a locked wallet, password or not.
// regression: D225
#[tokio::test]
async fn nothing_is_paid_from_a_locked_wallet() {
    if !ready() {
        return;
    }
    holds(
        "a lock is final",
        r#"permit (principal, action == Action::"send", resource)
        when { !context.walletLocked };"#,
    )
    .await;
}

/// A request whose simulation didn't match what was asked is never allowed, password or not.
// regression: D223
#[tokio::test]
async fn nothing_is_allowed_when_the_simulation_didnt_match() {
    if !ready() {
        return;
    }
    holds(
        "simulation mismatch is final",
        r#"permit (principal, action == Action::"send", resource)
        when { context.simulation != "mismatch" };"#,
    )
    .await;
}

/// The policy is never looser than the one before D204 (kept as `legacy-D187.cedar`): every
/// request it allows, the old one allowed too.
// regression: D204
#[tokio::test]
async fn never_looser_than_the_policy_before_d204() {
    if !ready() {
        return;
    }
    holds("not looser than D187", &policy_file("legacy-D187.cedar")).await;
}

/// The proofs can fail: a policy with the weekly-cap rule removed is caught, with the request.
#[tokio::test]
async fn a_weakened_policy_is_caught() {
    if !ready() {
        return;
    }
    let weakened = policy_file("policy.cedar").replace(
        "context.weekTotal > resource.weeklyCapGwei",
        "context.weekTotal > resource.weeklyCapGwei + resource.weeklyCapGwei",
    );
    assert_ne!(weakened, policy_file("policy.cedar"));
    let property = policies(
        r#"permit (principal, action == Action::"send", resource)
        when { context.passwordVerified || context.asset != "ETH" ||
               (if resource has weeklyCapGwei then context.weekTotal <= resource.weeklyCapGwei else true) };"#,
    );
    assert!(implies(&policies(&weakened), &property).await.is_some());
}
