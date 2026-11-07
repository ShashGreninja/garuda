//! f010202. Approval screen, built only from resolved data (never LLM text).

use std::io::IsTerminal;

use alloy_primitives::U256;
use anyhow::{Result, bail};
use dialoguer::Confirm;

use crate::input::fmt_eth;
use crate::types::{CapKind, Network, Preflight, ResolvedTx};

const GWEI: u64 = 1_000_000_000;

/// Plain-English summary plus a before/after figure. Pure, so it can be snapshot-tested.
pub fn render(tx: &ResolvedTx, pre: &Preflight, net: &Network) -> String {
    // Preflight has already checked that amount + gas fits. Saturating maths here only
    // matters if a caller builds a Preflight by hand; it must never panic the screen.
    let gas_cost = U256::from(pre.gas_units).saturating_mul(pre.gas_price_wei);
    let total = tx.amount_wei.saturating_add(gas_cost);
    let after = pre.balance_wei.saturating_sub(total);

    let mut lines = Vec::new();
    lines.push(summary(tx, net));
    lines.push(String::new());
    lines.push(format!("  From  {}", tx.payer_name));
    lines.push(format!("        {}", tx.payer_address));
    lines.push(format!(
        "  To    {}",
        tx.payee_name.as_deref().unwrap_or("one-off payee")
    ));
    lines.push(format!("        {}", tx.payee_address));

    lines.push(String::new());
    lines.push(format!(
        "  {} ETH  ─── {} ETH ───▶  ≈ {} ETH",
        fmt_eth(pre.balance_wei),
        fmt_eth(tx.amount_wei),
        fmt_eth(after)
    ));
    lines.push("  before       payment        after gas".to_string());

    lines.push(String::new());
    lines.push(format!(
        "  Estimated gas  {} ETH ({} units at {} gwei)",
        fmt_eth(gas_cost),
        commas(pre.gas_units),
        fmt_gwei(pre.gas_price_wei)
    ));
    lines.push(format!(
        "  Total cost     {} ETH (payment + gas)",
        fmt_eth(total)
    ));

    lines.push(String::new());
    lines.push(payee_status(tx));
    if tx.payee_known && tx.tx_cap_wei.is_none() && tx.weekly_cap_wei.is_none() {
        lines.push("  ! No caps set for this payee".to_string());
    }
    if !tx.cap_breaches.is_empty() {
        lines.push("  !!! cap overridden with policy password !!!".to_string());
        for b in &tx.cap_breaches {
            let label = match b.kind {
                CapKind::PerTx => "per-transaction",
                CapKind::Weekly => "weekly",
            };
            lines.push(format!(
                "      {label} cap {} ETH, attempted {} ETH",
                fmt_eth(b.cap_wei),
                fmt_eth(b.attempted_wei)
            ));
        }
    }
    if let Some(cap) = tx.tx_cap_wei {
        lines.push(cap_usage("per-transaction", tx.amount_wei, cap));
    }
    if let Some(cap) = tx.weekly_cap_wei {
        lines.push(cap_usage("weekly", tx.week_total_wei, cap));
    }

    lines.push(network_notice(net));
    lines.join("\n")
}

fn summary(tx: &ResolvedTx, net: &Network) -> String {
    let payee = match &tx.payee_name {
        Some(name) => format!("\"{name}\""),
        None => "a one-off payee".to_string(),
    };
    format!(
        "You are about to send {} ETH from \"{}\" to {} on {}.",
        fmt_eth(tx.amount_wei),
        tx.payer_name,
        payee,
        network_label(net)
    )
}

fn payee_status(tx: &ResolvedTx) -> String {
    if tx.payee_known {
        "  ✓ Known payee".to_string()
    } else if tx.tx_cap_wei.is_none() && tx.weekly_cap_wei.is_none() {
        "  ! One-off payee: no cap applies".to_string()
    } else {
        "  ! One-off payee".to_string()
    }
}

fn cap_usage(label: &str, used: U256, cap: U256) -> String {
    let mark = if used > cap {
        "✗"
    } else if at_least_80_percent(used, cap) {
        "⚠"
    } else {
        "✓"
    };
    format!(
        "  {mark} {} of {label} cap ({} of {} ETH)",
        percent(used, cap),
        fmt_eth(used),
        fmt_eth(cap)
    )
}

fn percent(used: U256, cap: U256) -> String {
    if cap.is_zero() {
        return "over".to_string();
    }
    let p = used.saturating_mul(U256::from(100u64)) / cap;
    if p.is_zero() && !used.is_zero() {
        "<1%".to_string()
    } else {
        format!("{p}%")
    }
}

fn at_least_80_percent(used: U256, cap: U256) -> bool {
    !cap.is_zero() && used.saturating_mul(U256::from(5u64)) >= cap.saturating_mul(U256::from(4u64))
}

fn network_label(net: &Network) -> &str {
    match net.name {
        "sepolia" => "Sepolia (testnet)",
        "anvil" => "anvil (local test chain)",
        other => other,
    }
}

fn network_notice(net: &Network) -> String {
    match net.name {
        "sepolia" => format!("  Sepolia testnet (chain {}): no real value", net.chain_id),
        "anvil" => format!(
            "  anvil local chain (chain {}): no real value",
            net.chain_id
        ),
        other => format!(
            "  {other} (chain {}): test network only, no real value",
            net.chain_id
        ),
    }
}

fn fmt_gwei(wei: U256) -> String {
    let (whole, frac) = wei.div_rem(U256::from(GWEI));
    let frac = format!("{:09}", frac.to::<u64>());
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{frac}")
    }
}

fn commas(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `[y] send / [n] cancel`, defaulting to cancel.
pub fn confirm() -> Result<bool> {
    if !std::io::stdin().is_terminal() {
        bail!("approval needs an interactive terminal; nothing was sent");
    }
    Ok(Confirm::new()
        .with_prompt("Send this transaction? [y] send / [n] cancel")
        .default(false)
        .interact()?)
}
