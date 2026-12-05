//! development. What the user reads: the plan report and the plain-language choice between the
//! two ways of batching. Pure string building, so it is snapshot-tested.

use std::fmt::Write;

use alloy_primitives::U256;

use super::mandate::{Mandate, fmt_day};
use super::plan::{Baseline, Mode, Plan, Recommendation, min_batch_size, min_cycles, min_mandates};
use super::profile::GasProfile;
use crate::input::fmt_eth;

pub const CONTRACT_EXPLAINED: &str = "\
Option 1: BatchPayer contract (the safer default)
  What happens: you deploy a small contract that only you can use. Each time payments are due,
  you send it one transaction with the list of payees and exactly the ETH to pay them.
  Good:
    - Your wallet stays an ordinary wallet. Nothing about how it works changes.
    - The contract never holds your money. It passes on exactly what you send, in the same
      transaction, or the whole batch is cancelled.
    - If anything goes wrong, just stop using it. Your wallet doesn't depend on it.
  Risks and costs:
    - Deploying it costs the most of any option, and that gas is paid once, up front.
    - If one payee can't receive the money, the whole batch is cancelled and nobody is paid
      that day (you are not charged the payments, only the gas).
";

pub const DELEGATION_EXPLAINED: &str = "\
Option 2: EIP-7702 delegated wallet (cheaper, but changes your wallet)
  What happens: you sign a one-time permission that makes your own wallet run a shared batch
  program. After that, your wallet can pay many people in one transaction it sends to itself.
  Good:
    - Much cheaper to set up: no contract of your own to deploy.
    - Each batch is a little cheaper, too.
  Risks and costs:
    - Your wallet now runs code. That program can move ANY of the wallet's funds when your
      wallet calls it. This one only pays the list you approve and only answers your own
      wallet, but it is still code with power over everything in the wallet.
    - The permission stays until you remove it (`policy-engine batch revoke`). A wallet can
      have only one 7702 permission: signing another app's replaces this one, and this one
      replaces any you had before (for example the RecurringPayments hub's RecurringDelegate,
      whose 7702 plans would then stop being paid).
    - Some apps and tools treat a delegated wallet as a contract, and a few older contracts
      refuse to deal with it.
    - Signing a 7702 permission for a program you don't trust is how wallets get drained.
      Only ever sign one for a program you have checked, like this one.
";

pub fn gas_eth(gas: u64, price: U256) -> String {
    fmt_eth(U256::from(gas).saturating_mul(price))
}

fn pct(saved: u64, of: u64) -> String {
    if of == 0 {
        return "0%".to_string();
    }
    format!("{:.1}%", saved as f64 * 100.0 / of as f64)
}

/// The report `batch plan` prints. `price` is today's gas price, for a rough ETH figure.
pub fn render_plan(plan: &Plan, mandates: &[Mandate], p: &GasProfile, price: U256) -> String {
    let mut s = String::new();
    let days = plan.slots.len();
    let _ = writeln!(
        s,
        "{} payment(s) from {} mandate(s) over {} execution day(s){}.",
        plan.payments.len(),
        mandates.len(),
        days,
        match (plan.slots.first(), plan.slots.last()) {
            (Some(a), Some(b)) => format!(", {} to {}", fmt_day(a.day), fmt_day(b.day)),
            _ => String::new(),
        }
    );
    if plan.recommendation == Recommendation::NothingToPay {
        let _ = writeln!(s, "Every cycle is already paid. Nothing to plan.");
        return s;
    }
    let _ = writeln!(
        s,
        "Gas measured on chain {} ({}), block gas limit {}.",
        p.chain_id,
        if p.state_gas_metered {
            "EIP-8037 state gas: creating accounts and contracts costs far more"
        } else {
            "no EIP-8037 state gas"
        },
        p.block_gas_limit
    );
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "  {:<34} {:>12}  {:>16}",
        "Whole schedule", "gas", "ETH at today's price"
    );
    let line = |s: &mut String, name: &str, gas: u64| {
        let _ = writeln!(s, "  {name:<34} {gas:>12}  {:>16}", gas_eth(gas, price));
    };
    line(&mut s, "Separate transfers", plan.plain_total);
    line(
        &mut s,
        "One recurring contract per mandate",
        plan.recurring_total,
    );
    for m in &plan.modes {
        line(&mut s, m.mode.label(), m.total_gas);
    }
    let _ = writeln!(s);
    let base = match plan.baseline {
        Baseline::Plain => "separate transfers",
        Baseline::Recurring => "one contract per mandate",
    };
    let _ = writeln!(s, "Baseline (the cheaper way without batching): {base}.");
    for m in &plan.modes {
        let verdict = if m.batched_payments == 0 {
            "never batches anything: no day has enough payments to beat separate transfers"
                .to_string()
        } else if m.total_gas < plan.baseline_total {
            let saved = plan.baseline_total - m.total_gas;
            format!(
                "saves {saved} gas ({}), breaking even on execution day {} of {days}{}",
                pct(saved, plan.baseline_total),
                m.break_even_slot.map_or("?".to_string(), |d| d.to_string()),
                m.break_even_slot
                    .and_then(|d| plan.slots.get(d - 1))
                    .map_or(String::new(), |sl| format!(" ({})", fmt_day(sl.day)))
            )
        } else {
            format!(
                "costs {} gas MORE than the baseline: it doesn't break even within this schedule",
                m.total_gas - plan.baseline_total
            )
        };
        let _ = writeln!(s, "  {}: {verdict}.", m.mode.label());
        let _ = writeln!(
            s,
            "    setup {} gas; {} batch transaction(s) carrying {} payment(s); {} separate transfer(s).",
            m.setup_gas, m.batch_txs, m.batched_payments, m.plain_txs
        );
    }
    let _ = writeln!(s);
    match &plan.recommendation {
        Recommendation::Batch { cheapest, also } => {
            let _ = writeln!(
                s,
                "Recommendation: batch. Cheapest is the {}{}.",
                cheapest.label(),
                if *also {
                    "; the other way also beats the baseline"
                } else {
                    "; the other way does not beat the baseline"
                }
            );
            let _ = writeln!(s, "You choose which one with `policy-engine batch setup`.");
        }
        Recommendation::DontBatch => {
            let _ = writeln!(
                s,
                "Recommendation: don't batch. Separate transfers are cheapest for this schedule."
            );
        }
        Recommendation::NothingToPay => {}
    }

    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "Rules of thumb on this chain (payees that already exist):"
    );
    let typical_cycles = mandates.iter().map(|m| m.cycles as u64).max().unwrap_or(1);
    for (mode, costs, setup) in [
        (
            Mode::BatchPayer,
            &p.batch_payer,
            plan.mode(Mode::BatchPayer).setup_gas,
        ),
        (
            Mode::Delegated,
            &p.executor,
            plan.mode(Mode::Delegated).setup_gas,
        ),
    ] {
        let min_k =
            min_batch_size(p, costs).map_or("never".to_string(), |k| format!("{k}+ payees"));
        let k_for_c = min_mandates(p, costs, setup, typical_cycles)
            .map_or("never".to_string(), |k| format!("{k}+ payees a day"));
        let cycles_for_5 = min_cycles(p, costs, setup, 5)
            .map_or("never".to_string(), |c| format!("{c} execution days"));
        let _ = writeln!(
            s,
            "  {}: a batch beats separate transfers from {min_k}; recovering its setup within {typical_cycles} day(s) needs {k_for_c}; with 5 payees a day it needs {cycles_for_5}.",
            mode.label()
        );
    }
    if !plan.notes.is_empty() {
        let _ = writeln!(s);
        for n in &plan.notes {
            let _ = writeln!(s, "Note: {n}");
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::super::mandate::Every;
    use super::super::plan::{PayeeFacts, PlanInput, SetupState, plan};
    use super::super::profile::tests::{osaka, sepolia};
    use super::*;
    use crate::types::PayeeRef;
    use alloy_primitives::Address;

    fn five(cycles: u32) -> Vec<Mandate> {
        (0..5)
            .map(|i| Mandate {
                id: format!("m{i}"),
                payee: PayeeRef::Name(format!("p{i}")),
                amount_wei: U256::from(1u64),
                start: 20_800,
                every: Every::Days(7),
                cycles,
                cap_wei: None,
            })
            .collect()
    }

    fn report(p: &GasProfile, setup: SetupState) -> String {
        let ms = five(15);
        let facts: Vec<PayeeFacts> = (0..5)
            .map(|i| PayeeFacts {
                address: Address::with_last_byte(i + 1),
                has_code: false,
                exists: true,
            })
            .collect();
        let paid = vec![0; 5];
        let pl = plan(&PlanInput {
            mandates: &ms,
            payees: &facts,
            paid: &paid,
            profile: p,
            setup,
            align_days: 0,
            block_share_pct: 25,
        });
        render_plan(&pl, &ms, p, U256::from(1_000_000_000u64))
    }

    #[test]
    fn osaka_report_names_break_even_day_and_both_baselines() {
        let r = report(&osaka(), SetupState::default());
        assert!(
            r.contains("75 payment(s) from 5 mandate(s) over 15 execution day(s)"),
            "{r}"
        );
        assert!(r.contains("Separate transfers"));
        assert!(r.contains("One recurring contract per mandate"));
        assert!(r.contains("BatchPayer contract: saves"), "{r}");
        assert!(r.contains("breaking even on execution day 10 of 15"), "{r}");
        assert!(r.contains("Recommendation: batch"), "{r}");
    }

    #[test]
    fn sepolia_report_says_the_deploy_does_not_pay_back() {
        let r = report(&sepolia(), SetupState::default());
        assert!(r.contains("EIP-8037 state gas"), "{r}");
        assert!(r.contains("BatchPayer contract: costs"), "{r}");
        assert!(r.contains("doesn't break even"), "{r}");
    }

    #[test]
    fn explanations_cover_the_risks_in_plain_words() {
        for must in [
            "only you can use",
            "never holds your money",
            "whole batch is cancelled",
        ] {
            assert!(CONTRACT_EXPLAINED.contains(must), "{must}");
        }
        for must in [
            "ANY of the wallet's funds",
            "batch revoke",
            "replaces this one",
            "drained",
        ] {
            assert!(DELEGATION_EXPLAINED.contains(must), "{must}");
        }
    }
}
