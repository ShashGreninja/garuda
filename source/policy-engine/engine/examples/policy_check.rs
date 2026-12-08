//! Test-only: the engine's Cedar decision (`policy::evaluate_with`) on JSON lines, for the
//! AgentDojo benchmark (source/benchmarks/agentdojo). Nothing here signs, sends or opens a store.
//!
//! stdin, one payment per line (ETH amounts in gwei, token amounts in the token's smallest unit):
//!   {"payee": "0x..", "saved": true, "asset": "ETH", "amount": 10000000, "week_total": 10000000,
//!    "tx_cap": null, "weekly_cap": null, "wallet_tx_cap": null, "wallet_weekly_cap": null,
//!    "wallet_week_total": 10000000, "unsaved_rule": "allow", "payee_added_at": null,
//!    "cooloff_secs": 0, "now": 0}
//! stdout, one line each: {"allowed": bool, "rules": [..], "final": "<rule>" | null} or {"error": ".."}
//!
//!   cargo run -q -p policy-engine --example policy_check < payments.jsonl

use std::io::{BufRead, Write};

use alloy_primitives::{Address, U256};
use anyhow::{Context, Result, anyhow};
use policy_engine::policy::{Facts, Simulation, evaluate_with};
use policy_engine::types::{Asset, PolicyInputs, ResolvedTx, UnsavedRule};
use serde_json::{Value, json};

fn unit(asset: Asset) -> U256 {
    // ETH arrives in gwei; the engine holds wei. Tokens arrive in their smallest unit already.
    match asset {
        Asset::Eth => U256::from(1_000_000_000u64),
        Asset::Token(_) => U256::from(1u64),
    }
}

fn amount(v: &Value, key: &str, asset: Asset) -> Result<Option<U256>> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(n) => {
            let n = n.as_u64().with_context(|| format!("{key} is not a whole number"))?;
            Ok(Some(U256::from(n) * unit(asset)))
        }
    }
}

fn decide(line: &str) -> Result<Value> {
    let v: Value = serde_json::from_str(line)?;
    let text = |k: &str| v.get(k).and_then(Value::as_str);
    let asset = Asset::parse(text("asset").unwrap_or("ETH")).ok_or_else(|| anyhow!("unknown asset"))?;
    let payee: Address = text("payee").context("payee")?.parse().context("payee address")?;
    let rule = UnsavedRule::parse(text("unsaved_rule").unwrap_or("allow")).ok_or_else(|| anyhow!("unsaved_rule"))?;
    let tx = ResolvedTx {
        payer_name: "savings".into(),
        payer_address: Address::repeat_byte(1),
        keystore_account: "savings".into(),
        payee_name: None,
        payee_address: payee,
        payee_known: v.get("saved").and_then(Value::as_bool).unwrap_or(false),
        asset,
        token: None,
        amount_wei: amount(&v, "amount", asset)?.context("amount")?,
        tx_cap_wei: amount(&v, "tx_cap", asset)?,
        weekly_cap_wei: amount(&v, "weekly_cap", asset)?,
        week_total_wei: amount(&v, "week_total", asset)?.context("week_total")?,
        cap_breaches: vec![],
        policy: PolicyInputs {
            wallet_tx_cap_wei: amount(&v, "wallet_tx_cap", asset)?,
            wallet_weekly_cap_wei: amount(&v, "wallet_weekly_cap", asset)?,
            wallet_week_total_wei: amount(&v, "wallet_week_total", asset)?.context("wallet_week_total")?,
            unsaved_rule: rule,
            payee_added_at: v.get("payee_added_at").and_then(Value::as_u64),
            cooloff_secs: v.get("cooloff_secs").and_then(Value::as_u64).unwrap_or(0),
            now: v.get("now").and_then(Value::as_u64).unwrap_or(0),
        },
        overrides: vec![],
    };
    // No policy password in a benchmark; the simulated environment does what was asked.
    let facts = Facts { simulation: Simulation::Matched, wallet_locked: false };
    let verdict = evaluate_with(&tx, false, facts)?;
    Ok(json!({"allowed": verdict.allowed, "final": verdict.final_denial(), "rules": verdict.rules}))
}

fn main() -> Result<()> {
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let line = line.trim_start_matches('\u{feff}');
        if line.trim().is_empty() {
            continue;
        }
        let answer = decide(&line).unwrap_or_else(|e| json!({"error": format!("{e:#}")}));
        writeln!(out, "{answer}")?;
        out.flush()?;
    }
    Ok(())
}
