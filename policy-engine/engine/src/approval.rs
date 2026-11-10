//! f010202. Approval screen, built only from resolved data (never LLM text).

use std::io::IsTerminal;

use alloy_primitives::U256;
use anyhow::{Result, bail};
use dialoguer::Confirm;

use crate::input::{fmt_eth, fmt_units};
use crate::types::{CapKind, Network, Preflight, ResolvedTx};

/// Plain-English summary plus a before/after figure. Pure, so it can be snapshot-tested.
/// `tags` are the categories the user picked before the payment; they are shown so the
/// approval covers what will be recorded, not only what will be sent.
pub fn render(tx: &ResolvedTx, pre: &Preflight, net: &Network, tags: &[String]) -> String {
    // Gas is at most units x max fee; the chain charges the real base fee + tip, which is
    // lower. Preflight has already checked that amount + max gas fits. Saturating maths here
    // only matters if a caller builds a Preflight by hand; it must never panic the screen.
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
    if !tags.is_empty() {
        lines.push(format!("  Tag   {}", tags.join(", ")));
    }

    lines.push(String::new());
    lines.push(format!(
        "  {} ETH  ─── {} ETH ───▶  ≥ {} ETH",
        fmt_eth(pre.balance_wei),
        fmt_eth(tx.amount_wei),
        fmt_eth(after)
    ));
    lines.push("  before       payment        after gas".to_string());

    lines.push(String::new());
    lines.push(format!(
        "  Gas, at most   {} ETH ({} units at up to {} gwei)",
        fmt_eth(gas_cost),
        commas(pre.gas_units),
        fmt_units(pre.gas_price_wei, 9)
    ));
    lines.push(format!(
        "  Total, at most {} ETH (payment + gas)",
        fmt_eth(total)
    ));

    lines.push(String::new());
    lines.extend(checks(tx));
    lines.push(network_notice(net));
    lines.join("\n")
}

/// One screen for every payment in the request, each payee next to its own amount and caps
/// (PIPELINE-OUTPUT 2.4 rule 6), with the balance and gas figures for the whole batch.
/// A single payment gets the `render` screen unchanged.
pub fn render_all(txs: &[ResolvedTx], pres: &[Preflight], net: &Network) -> String {
    if let ([tx], [pre]) = (txs, pres) {
        return render(tx, pre, net, &[]);
    }
    let payments = txs
        .iter()
        .fold(U256::ZERO, |sum, tx| sum.saturating_add(tx.amount_wei));
    let gas_cost = pres.iter().fold(U256::ZERO, |sum, pre| {
        sum.saturating_add(U256::from(pre.gas_units).saturating_mul(pre.gas_price_wei))
    });
    let gas_units = pres.iter().map(|p| p.gas_units).sum::<u64>();
    let total = payments.saturating_add(gas_cost);
    let balance = pres.iter().map(|p| p.balance_wei).min().unwrap_or_default();
    let after = balance.saturating_sub(total);
    let first = &txs[0];

    let mut lines = vec![
        format!(
            "You are about to send {} ETH in total from \"{}\" to {} payees on {}.",
            fmt_eth(payments),
            first.payer_name,
            txs.len(),
            network_label(net)
        ),
        String::new(),
        format!("  From  {}", first.payer_name),
        format!("        {}", first.payer_address),
    ];
    for (i, tx) in txs.iter().enumerate() {
        lines.push(String::new());
        lines.push(format!(
            "  {}. {} ETH to {}",
            i + 1,
            fmt_eth(tx.amount_wei),
            tx.payee_name.as_deref().unwrap_or("one-off payee")
        ));
        lines.push(format!("     {}", tx.payee_address));
        lines.extend(checks(tx).into_iter().map(|l| format!("   {l}")));
    }

    lines.push(String::new());
    lines.push(format!(
        "  {} ETH  ─── {} ETH ───▶  ≥ {} ETH",
        fmt_eth(balance),
        fmt_eth(payments),
        fmt_eth(after)
    ));
    lines.push("  before       payments       after gas".to_string());
    lines.push(String::new());
    lines.push(format!(
        "  Gas, at most   {} ETH ({} transactions, {} units)",
        fmt_eth(gas_cost),
        txs.len(),
        commas(gas_units)
    ));
    lines.push(format!(
        "  Total, at most {} ETH (payments + gas)",
        fmt_eth(total)
    ));
    lines.push(network_notice(net));
    lines.join("\n")
}

/// Payee status, cap warnings and cap usage for one payment.
fn checks(tx: &ResolvedTx) -> Vec<String> {
    let mut lines = vec![payee_status(tx)];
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
    lines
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
    let scaled = used.saturating_mul(U256::from(100u64));
    let mut p = scaled / cap;
    // Round up when over the cap, so a breach never reads as "100%".
    if used > cap && !(scaled % cap).is_zero() {
        p += U256::from(1u64);
    }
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
/// stdout must be a terminal too: the screen is printed there, and approving without
/// seeing it (e.g. `run ... > log`) is not a human check.
pub fn confirm(count: usize) -> Result<bool> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("approval needs an interactive terminal (stdin and stdout); nothing was sent");
    }
    Ok(Confirm::new()
        .with_prompt(if count == 1 {
            "Send this transaction? [y] send / [n] cancel".to_string()
        } else {
            format!("Send all {count} transactions? [y] send / [n] cancel")
        })
        .default(false)
        .interact()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_never_hides_a_breach() {
        let w = U256::from;
        assert_eq!(percent(w(1_000_000_001u64), w(1_000_000_000u64)), "101%");
        assert_eq!(percent(w(9_999u64), w(10_000u64)), "99%");
        assert_eq!(percent(w(2u64), w(1u64)), "200%");
        assert_eq!(percent(w(1u64), w(1_000u64)), "<1%");
    }
}
