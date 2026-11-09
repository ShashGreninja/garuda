//! f020202. Decides whether, when and which recurring payments to batch. Pure: no chain, no
//! prompts. Every number is gas units from a measured [`GasProfile`].
//!
//! Over the whole schedule (every remaining cycle of every mandate) it prices:
//! - **plain**: one ordinary transfer per payment;
//! - **recurring**: one deployed contract per mandate, called once per cycle;
//! - **BatchPayer** and **EIP-7702**: one-time setup, then per execution day the payments
//!   worth batching go in as few transactions as the limits allow, and the rest go plain.
//!
//! Batching is recommended only when it beats the cheaper of plain and recurring.

use std::collections::HashSet;

use alloy_primitives::Address;

use super::mandate::Mandate;
use super::profile::{BatchCosts, GasProfile, TX_GAS_CAP, TXPOOL_MAX_TX_BYTES};

/// What the chain says about a mandate's payee, read before planning.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PayeeFacts {
    pub address: Address,
    /// Has code (a contract, or an account delegated with EIP-7702). Never batched: the
    /// batch forwards only the 2300-gas stipend, and a reverting payee would sink the batch.
    pub has_code: bool,
    /// Has a balance, nonce or code. The first payment to an empty account creates it.
    pub exists: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SetupState {
    pub batch_payer_deployed: bool,
    pub executor_deployed: bool,
    pub delegated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    BatchPayer,
    Delegated,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::BatchPayer => "BatchPayer contract",
            Mode::Delegated => "EIP-7702 delegated account",
        }
    }
}

pub struct PlanInput<'a> {
    pub mandates: &'a [Mandate],
    /// Index-aligned with `mandates`.
    pub payees: &'a [PayeeFacts],
    /// Cycles already paid, index-aligned with `mandates`.
    pub paid: &'a [u32],
    pub profile: &'a GasProfile,
    pub setup: SetupState,
    /// Payments due up to this many days after the first one in a group are paid with it
    /// (early). 0 = only payments due on the same day are grouped. Never pays late.
    pub align_days: u32,
    /// A batch may use at most this share of a block, so it is not left waiting for an
    /// almost empty block.
    pub block_share_pct: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Payment {
    pub mandate: usize,
    /// 0-based cycle number.
    pub cycle: u32,
    pub due: i64,
    /// First payment ever to an account that does not exist yet.
    pub creates_account: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    /// The day these payments go out: the earliest due date in the group.
    pub day: i64,
    /// Indices into `Plan::payments`.
    pub payments: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SlotPlan {
    /// Batch transactions, each a list of indices into `Plan::payments`.
    pub batches: Vec<Vec<usize>>,
    /// Payments sent as ordinary transfers.
    pub plain: Vec<usize>,
    pub gas: u64,
    /// Gas the same payments would cost sent plain.
    pub gas_if_plain: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModePlan {
    pub mode: Mode,
    /// Setup still to pay (0 if already done).
    pub setup_gas: u64,
    pub total_gas: u64,
    pub slots: Vec<SlotPlan>,
    /// 1-based execution day (slot) on which cumulative cost first drops to or below the
    /// baseline's, counting setup up front. `None`: never within the schedule.
    pub break_even_slot: Option<usize>,
    pub batched_payments: usize,
    pub batch_txs: usize,
    pub plain_txs: usize,
    /// Largest batch the limits allow when every payee already exists.
    pub max_batch: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Baseline {
    Plain,
    Recurring,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Recommendation {
    /// Batching beats the baseline with this mode (the cheaper one); `also` is true when
    /// the other mode beats it too.
    Batch {
        cheapest: Mode,
        also: bool,
    },
    DontBatch,
    NothingToPay,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub payments: Vec<Payment>,
    pub slots: Vec<Slot>,
    pub plain_total: u64,
    pub recurring_total: u64,
    pub baseline: Baseline,
    pub baseline_total: u64,
    pub modes: Vec<ModePlan>,
    pub recommendation: Recommendation,
    pub notes: Vec<String>,
}

impl Plan {
    pub fn mode(&self, mode: Mode) -> &ModePlan {
        self.modes
            .iter()
            .find(|m| m.mode == mode)
            .expect("both modes are always planned")
    }
}

/// Every remaining payment, in the order they fall due (ties: file order).
pub fn payments(input: &PlanInput) -> Vec<Payment> {
    let mut out = Vec::new();
    for (i, m) in input.mandates.iter().enumerate() {
        let first = input.paid.get(i).copied().unwrap_or(0);
        for cycle in first..m.cycles {
            out.push(Payment {
                mandate: i,
                cycle,
                due: m.due(cycle),
                creates_account: false,
            });
        }
    }
    out.sort_by_key(|p| (p.due, p.mandate, p.cycle));
    // Only the first payment to an empty account creates it, whichever mandate makes it.
    let mut seen: HashSet<Address> = HashSet::new();
    for p in &mut out {
        let facts = input.payees[p.mandate];
        if seen.insert(facts.address) && !facts.exists {
            p.creates_account = true;
        }
    }
    out
}

/// Groups payments into execution days. Greedy from the earliest: a group takes every
/// payment due within `align_days` of its first, so nothing is ever paid late.
pub fn slots(payments: &[Payment], align_days: u32) -> Vec<Slot> {
    let mut out: Vec<Slot> = Vec::new();
    for (i, p) in payments.iter().enumerate() {
        match out.last_mut() {
            Some(s) if p.due <= s.day + i64::from(align_days) => s.payments.push(i),
            _ => out.push(Slot {
                day: p.due,
                payments: vec![i],
            }),
        }
    }
    out
}

/// Per-transaction limits a batch must stay under. Also used by f020203's `multi::plan`.
pub struct Limits {
    pub regular: u64,
    pub total: u64,
    pub calldata: u64,
}

pub fn limits(profile: &GasProfile, block_share_pct: u64) -> Limits {
    // 5% under the cap: the estimate at send time can come in a little above the model.
    let regular = TX_GAS_CAP / 100 * 95;
    let block = profile.block_gas_limit / 100 * block_share_pct.clamp(1, 100);
    Limits {
        regular: if profile.state_gas_metered {
            regular
        } else {
            regular.min(block)
        },
        total: block,
        // Leave 2 KiB of the pool limit for the signature, fields and RLP framing.
        calldata: TXPOOL_MAX_TX_BYTES - 2 * 1024,
    }
}

/// ABI-encoded `pay(address[],uint256[])`: selector, two offsets, two lengths, 64 bytes a payee.
pub fn calldata_len(k: usize) -> u64 {
    4 + 4 * 32 + 64 * k as u64
}

fn plan_slot(
    input: &PlanInput,
    pays: &[Payment],
    slot: &Slot,
    costs: &BatchCosts,
    lim: &Limits,
) -> SlotPlan {
    let p = input.profile;
    let plain_cost = |i: usize| p.plain(pays[i].creates_account);
    let batch_cost = |i: usize| {
        if pays[i].creates_account {
            costs.per_new
        } else {
            costs.per_existing
        }
    };
    let gas_if_plain: u64 = slot.payments.iter().map(|&i| plain_cost(i)).sum();

    // Worth batching: no code at the payee, and cheaper inside a batch than on its own.
    let mut candidates: Vec<usize> = slot
        .payments
        .iter()
        .copied()
        .filter(|&i| !input.payees[pays[i].mandate].has_code && batch_cost(i) < plain_cost(i))
        .collect();
    // Biggest saving first, so if the limits split the day, the weakest end up last.
    candidates.sort_by_key(|&i| std::cmp::Reverse(plain_cost(i) - batch_cost(i)));

    let mut batches: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let (mut reg, mut tot) = (costs.fixed, costs.fixed);
    for i in candidates {
        let r = p.regular_part(costs, pays[i].creates_account);
        let t = batch_cost(i);
        let fits = reg + r <= lim.regular
            && tot + t <= lim.total
            && calldata_len(cur.len() + 1) <= lim.calldata;
        if !fits && !cur.is_empty() {
            batches.push(std::mem::take(&mut cur));
            (reg, tot) = (costs.fixed, costs.fixed);
        }
        cur.push(i);
        reg += r;
        tot += t;
    }
    if !cur.is_empty() {
        batches.push(cur);
    }

    // Keep a batch only if it beats sending its payments separately.
    let mut plain: Vec<usize> = Vec::new();
    batches.retain(|b| {
        let saving: u64 = b.iter().map(|&i| plain_cost(i) - batch_cost(i)).sum();
        let keep = saving > costs.fixed;
        if !keep {
            plain.extend(b);
        }
        keep
    });
    let batched: HashSet<usize> = batches.iter().flatten().copied().collect();
    plain.extend(slot.payments.iter().filter(|i| !batched.contains(i)));
    plain.sort_unstable();
    plain.dedup();

    let gas = batches
        .iter()
        .map(|b| costs.fixed + b.iter().map(|&i| batch_cost(i)).sum::<u64>())
        .sum::<u64>()
        + plain.iter().map(|&i| plain_cost(i)).sum::<u64>();
    SlotPlan {
        batches,
        plain,
        gas,
        gas_if_plain,
    }
}

/// Splits one execution day's payments (all of `pays`) into batches and separate transfers
/// for `mode`, exactly as `plan` would. Used by `batch run` on the day itself.
pub fn day_plan(input: &PlanInput, pays: &[Payment], mode: Mode) -> SlotPlan {
    let costs = match mode {
        Mode::BatchPayer => &input.profile.batch_payer,
        Mode::Delegated => &input.profile.executor,
    };
    let slot = Slot {
        day: pays.iter().map(|p| p.due).min().unwrap_or(0),
        payments: (0..pays.len()).collect(),
    };
    plan_slot(
        input,
        pays,
        &slot,
        costs,
        &limits(input.profile, input.block_share_pct),
    )
}

fn max_batch(costs: &BatchCosts, lim: &Limits) -> usize {
    let per = costs.per_existing.max(1);
    let by_regular = lim.regular.saturating_sub(costs.fixed) / per;
    let by_total = lim.total.saturating_sub(costs.fixed) / per;
    let by_bytes = (lim.calldata - calldata_len(0)) / 64;
    by_regular.min(by_total).min(by_bytes) as usize
}

pub fn plan(input: &PlanInput) -> Plan {
    let p = input.profile;
    let pays = payments(input);
    let slots = slots(&pays, input.align_days);
    let lim = limits(p, input.block_share_pct);

    let plain_total: u64 = pays.iter().map(|x| p.plain(x.creates_account)).sum();

    // One contract per mandate that still has cycles left: deploy, then pay() each cycle.
    let surcharge = p.contract_new_account_surcharge();
    let mut recurring_deploys = 0u64;
    let mut recurring_pays = vec![0u64; slots.len()];
    for (i, m) in input.mandates.iter().enumerate() {
        if input.paid.get(i).copied().unwrap_or(0) < m.cycles {
            recurring_deploys += p.recurring.deploy;
        }
    }
    for (s, slot) in slots.iter().enumerate() {
        for &i in &slot.payments {
            let x = &pays[i];
            let first = x.cycle == input.paid.get(x.mandate).copied().unwrap_or(0);
            let call = if first {
                p.recurring.first_pay
            } else {
                p.recurring.next_pay
            };
            recurring_pays[s] += call + if x.creates_account { surcharge } else { 0 };
        }
    }
    let recurring_total = recurring_deploys + recurring_pays.iter().sum::<u64>();

    let (baseline, baseline_total) = if recurring_total < plain_total {
        (Baseline::Recurring, recurring_total)
    } else {
        (Baseline::Plain, plain_total)
    };
    // Cumulative baseline cost after each slot.
    let mut baseline_cum = Vec::with_capacity(slots.len());
    let mut acc = if baseline == Baseline::Recurring {
        recurring_deploys
    } else {
        0
    };
    for (s, slot) in slots.iter().enumerate() {
        acc += match baseline {
            Baseline::Plain => slot
                .payments
                .iter()
                .map(|&i| p.plain(pays[i].creates_account))
                .sum::<u64>(),
            Baseline::Recurring => recurring_pays[s],
        };
        baseline_cum.push(acc);
    }

    let mut modes = Vec::new();
    for mode in [Mode::BatchPayer, Mode::Delegated] {
        let (costs, setup_gas) = match mode {
            Mode::BatchPayer => (
                &p.batch_payer,
                if input.setup.batch_payer_deployed {
                    0
                } else {
                    p.batch_payer.setup
                },
            ),
            Mode::Delegated => (
                &p.executor,
                (if input.setup.delegated {
                    0
                } else {
                    p.executor.setup
                }) + if input.setup.executor_deployed {
                    0
                } else {
                    p.executor.shared_deploy
                },
            ),
        };
        let plans: Vec<SlotPlan> = slots
            .iter()
            .map(|s| plan_slot(input, &pays, s, costs, &lim))
            .collect();
        let mut cum = setup_gas;
        let mut break_even_slot = None;
        for (s, sp) in plans.iter().enumerate() {
            cum += sp.gas;
            if break_even_slot.is_none() && cum <= baseline_cum[s] {
                break_even_slot = Some(s + 1);
            }
        }
        // Any later rise above the baseline (a run of unbatchable days) cancels a break-even.
        if cum > baseline_total {
            break_even_slot = None;
        }
        modes.push(ModePlan {
            mode,
            setup_gas,
            total_gas: cum,
            batched_payments: plans
                .iter()
                .map(|s| s.batches.iter().flatten().count())
                .sum(),
            batch_txs: plans.iter().map(|s| s.batches.len()).sum(),
            plain_txs: plans.iter().map(|s| s.plain.len()).sum(),
            max_batch: max_batch(costs, &lim),
            slots: plans,
            break_even_slot,
        });
    }

    let wins: Vec<&ModePlan> = modes
        .iter()
        .filter(|m| m.batched_payments > 0 && m.total_gas < baseline_total)
        .collect();
    let recommendation = if pays.is_empty() {
        Recommendation::NothingToPay
    } else if let Some(best) = wins.iter().min_by_key(|m| m.total_gas) {
        Recommendation::Batch {
            cheapest: best.mode,
            also: wins.len() == 2,
        }
    } else {
        Recommendation::DontBatch
    };

    let notes = notes(input, &pays, &slots, &modes);
    Plan {
        payments: pays,
        slots,
        plain_total,
        recurring_total,
        baseline,
        baseline_total,
        modes,
        recommendation,
        notes,
    }
}

fn notes(input: &PlanInput, pays: &[Payment], slots: &[Slot], modes: &[ModePlan]) -> Vec<String> {
    let p = input.profile;
    let mut out = Vec::new();
    let coded: Vec<&str> = input
        .mandates
        .iter()
        .zip(input.payees)
        .filter(|(_, f)| f.has_code)
        .map(|(m, _)| m.id.as_str())
        .collect();
    if !coded.is_empty() {
        out.push(format!(
            "Never batched, because the payee is a contract or a delegated account: {}.",
            coded.join(", ")
        ));
    }
    let creates = pays.iter().filter(|x| x.creates_account).count();
    if creates > 0 {
        if p.state_gas_metered {
            out.push(format!(
                "{creates} payment(s) create a new account, which costs {} gas whether batched or not (EIP-8037 state gas).",
                p.account_creation_state_gas()
            ));
        } else {
            out.push(format!(
                "{creates} payment(s) go to an account that doesn't exist yet. Those are sent separately: inside a batch, creating the account costs {} gas more.",
                p.contract_new_account_surcharge()
            ));
        }
    }
    let singles = slots.iter().filter(|s| s.payments.len() == 1).count();
    if singles * 2 > slots.len() && slots.len() > 1 {
        out.push(format!(
            "{singles} of {} execution days have a single payment, which never batches. Aligning due dates (--align-days) can group them.",
            slots.len()
        ));
    }
    for m in modes {
        let split = m.slots.iter().filter(|s| s.batches.len() > 1).count();
        if split > 0 {
            out.push(format!(
                "{}: {split} day(s) need more than one batch transaction to stay under the per-transaction gas cap, {}% of a block and the {} KiB transaction-size limit (at most {} existing payees per batch).",
                m.mode.label(),
                input.block_share_pct,
                TXPOOL_MAX_TX_BYTES / 1024,
                m.max_batch
            ));
        }
    }
    if !input.setup.executor_deployed && !input.setup.delegated {
        out.push(format!(
            "The EIP-7702 setup includes deploying the shared BatchExecutor ({} gas), which only the first wallet on this chain pays. Once it exists, delegating costs {} gas.",
            p.executor.shared_deploy, p.executor.setup
        ));
    }
    out.push(
        "Costs are in gas. Setup is paid at today's gas price and savings arrive at future prices, so a price change shifts the real break-even.".to_string(),
    );
    out
}

/// Smallest number of payees for which one batch costs less than sending each separately.
pub fn min_batch_size(p: &GasProfile, costs: &BatchCosts) -> Option<u64> {
    let saving = p.plain_existing.checked_sub(costs.per_existing)?;
    if saving == 0 {
        return None;
    }
    Some(costs.fixed / saving + 1)
}

/// Smallest number of execution days with `k` existing payees each that recovers `setup`.
pub fn min_cycles(p: &GasProfile, costs: &BatchCosts, setup: u64, k: u64) -> Option<u64> {
    let per_day = (k * p.plain_existing).checked_sub(costs.fixed + k * costs.per_existing)?;
    if per_day == 0 {
        return None;
    }
    Some(setup.div_ceil(per_day).max(1))
}

/// Smallest number of payees per day that recovers `setup` within `cycles` execution days.
pub fn min_mandates(p: &GasProfile, costs: &BatchCosts, setup: u64, cycles: u64) -> Option<u64> {
    let saving = p.plain_existing.checked_sub(costs.per_existing)?;
    if saving == 0 || cycles == 0 {
        return None;
    }
    // cycles * (k * saving - fixed) >= setup  <=>  k >= (setup / cycles + fixed) / saving
    let need = setup.div_ceil(cycles) + costs.fixed;
    Some(need.div_ceil(saving).max(2))
}

#[cfg(test)]
mod tests {
    use super::super::mandate::{Every, Mandate};
    use super::super::profile::tests::{osaka, sepolia};
    use super::*;
    use crate::types::PayeeRef;
    use alloy_primitives::U256;

    const DAY0: i64 = 20_800; // 2026-12-14

    fn m(i: usize, start: i64, every: Every, cycles: u32) -> Mandate {
        Mandate {
            id: format!("m{i}"),
            payee: PayeeRef::Name(format!("p{i}")),
            amount_wei: U256::from(1u64),
            start,
            every,
            cycles,
            cap_wei: None,
        }
    }

    fn facts(n: usize) -> Vec<PayeeFacts> {
        (0..n)
            .map(|i| PayeeFacts {
                address: Address::left_padding_from(&(i as u64 + 1).to_be_bytes()),
                has_code: false,
                exists: true,
            })
            .collect()
    }

    fn run(ms: &[Mandate], f: &[PayeeFacts], prof: &GasProfile, setup: SetupState) -> Plan {
        run_with(ms, f, prof, setup, 0)
    }

    fn run_with(
        ms: &[Mandate],
        f: &[PayeeFacts],
        prof: &GasProfile,
        setup: SetupState,
        align: u32,
    ) -> Plan {
        let paid = vec![0; ms.len()];
        plan(&PlanInput {
            mandates: ms,
            payees: f,
            paid: &paid,
            profile: prof,
            setup,
            align_days: align,
            block_share_pct: 25,
        })
    }

    fn same_day(k: usize, cycles: u32) -> Vec<Mandate> {
        (0..k)
            .map(|i| m(i, DAY0, Every::Days(30), cycles))
            .collect()
    }

    #[test]
    fn one_mandate_never_batches() {
        let p = run(
            &same_day(1, 100),
            &facts(1),
            &osaka(),
            SetupState::default(),
        );
        assert_eq!(p.recommendation, Recommendation::DontBatch);
        assert_eq!(p.mode(Mode::BatchPayer).batched_payments, 0);
    }

    #[test]
    fn two_payees_lose_three_win_per_batch() {
        let o = osaka();
        // 2 payees: 22,369 + 2 x 10,150 = 42,669 > 42,000 plain. 3 payees: 52,819 < 63,000.
        assert_eq!(min_batch_size(&o, &o.batch_payer), Some(3));
        let done = SetupState {
            batch_payer_deployed: true,
            executor_deployed: true,
            delegated: true,
        };
        let p2 = run(&same_day(2, 5), &facts(2), &o, done);
        assert_eq!(p2.recommendation, Recommendation::DontBatch);
        let p3 = run(&same_day(3, 5), &facts(3), &o, done);
        assert!(matches!(p3.recommendation, Recommendation::Batch { .. }));
    }

    #[test]
    fn break_even_cycle_matches_closed_form() {
        let o = osaka();
        // 5 payees a cycle on osaka save 105,000 - 73,119 = 31,881 gas a cycle with BatchPayer;
        // the 287,757 deploy is recovered on cycle 10.
        assert_eq!(
            min_cycles(&o, &o.batch_payer, o.batch_payer.setup, 5),
            Some(10)
        );
        let p = run(&same_day(5, 15), &facts(5), &o, SetupState::default());
        let bp = p.mode(Mode::BatchPayer);
        assert_eq!(bp.break_even_slot, Some(10));
        assert_eq!(p.plain_total, 15 * 5 * 21_000);
        assert_eq!(
            bp.total_gas,
            o.batch_payer.setup + 15 * (o.batch_payer.fixed + 5 * o.batch_payer.per_existing)
        );
        // 9 cycles is not enough, 10 is.
        let short = run(&same_day(5, 9), &facts(5), &o, SetupState::default());
        assert!(short.mode(Mode::BatchPayer).total_gas > short.baseline_total);
        let ten = run(&same_day(5, 10), &facts(5), &o, SetupState::default());
        assert!(ten.mode(Mode::BatchPayer).total_gas < ten.baseline_total);
    }

    #[test]
    fn min_mandates_for_given_cycles() {
        let o = osaka();
        // Over 15 cycles, BatchPayer needs ceil((287,757/15 + 22,369) / 10,850) = 4 payees.
        let k = min_mandates(&o, &o.batch_payer, o.batch_payer.setup, 15).unwrap();
        assert_eq!(k, 4);
        let p4 = run(&same_day(4, 15), &facts(4), &o, SetupState::default());
        assert!(p4.mode(Mode::BatchPayer).total_gas < p4.baseline_total);
        let p3 = run(&same_day(3, 15), &facts(3), &o, SetupState::default());
        assert!(p3.mode(Mode::BatchPayer).total_gas > p3.baseline_total);
    }

    #[test]
    fn eip_8037_makes_deploying_far_costlier_than_delegating() {
        let s = sepolia();
        let p = run(&same_day(5, 12), &facts(5), &s, SetupState::default());
        let bp = p.mode(Mode::BatchPayer);
        // The 1.9M-gas deploy can't be recovered in 12 cycles of 5 payees on Sepolia.
        assert!(bp.total_gas > p.baseline_total);
        // With the shared executor already on chain, delegating costs 58,061 gas once.
        let deployed = SetupState {
            executor_deployed: true,
            ..Default::default()
        };
        let p = run(&same_day(5, 12), &facts(5), &s, deployed);
        let d = p.mode(Mode::Delegated);
        assert!(d.total_gas < p.baseline_total);
        assert_eq!(d.break_even_slot, Some(3));
        assert_eq!(
            p.recommendation,
            Recommendation::Batch {
                cheapest: Mode::Delegated,
                also: false
            }
        );
    }

    #[test]
    fn recurring_contracts_are_a_baseline_but_never_the_cheaper_one_here() {
        for prof in [osaka(), sepolia()] {
            let p = run(&same_day(10, 24), &facts(10), &prof, SetupState::default());
            assert!(p.recurring_total > p.plain_total);
            assert_eq!(p.baseline, Baseline::Plain);
        }
        // The contract-per-mandate cost is computed exactly.
        let o = osaka();
        let p = run(&same_day(2, 3), &facts(2), &o, SetupState::default());
        assert_eq!(
            p.recurring_total,
            2 * (o.recurring.deploy + o.recurring.first_pay + 2 * o.recurring.next_pay)
        );
    }

    #[test]
    fn different_cycle_dates_only_batch_what_coincides() {
        let o = osaka();
        let done = SetupState {
            batch_payer_deployed: true,
            ..Default::default()
        };
        // Weekly x4 and every 14 days x2, same start: days 0, 7, 14, 21 vs 0, 14. Plus three
        // monthly mandates on day 0.
        let mut ms = vec![
            m(0, DAY0, Every::Days(7), 4),
            m(1, DAY0, Every::Days(14), 2),
        ];
        ms.extend((2..5).map(|i| m(i, DAY0, Every::Monthly, 1)));
        let p = run(&ms, &facts(5), &o, done);
        assert_eq!(p.slots.len(), 4);
        let sizes: Vec<usize> = p.slots.iter().map(|s| s.payments.len()).collect();
        assert_eq!(sizes, [5, 1, 2, 1]);
        let bp = p.mode(Mode::BatchPayer);
        // Only day 0 (5 payees) batches; 2 payees on day 14 lose to plain on osaka.
        assert_eq!(bp.slots[0].batches.len(), 1);
        assert!(bp.slots[1..].iter().all(|s| s.batches.is_empty()));
        assert_eq!(bp.batched_payments, 5);
    }

    #[test]
    fn mandates_ending_at_different_times() {
        let o = osaka();
        // 6 payees for 2 cycles, 2 of them continue to 10 cycles.
        let mut ms = same_day(6, 2);
        ms[0].cycles = 10;
        ms[1].cycles = 10;
        let p = run(&ms, &facts(6), &o, SetupState::default());
        let bp = p.mode(Mode::BatchPayer);
        assert_eq!(bp.slots.len(), 10);
        assert_eq!(bp.slots[0].batches[0].len(), 6);
        assert!(bp.slots[2..].iter().all(|s| s.batches.is_empty()));
    }

    #[test]
    fn alignment_groups_scattered_dates_without_paying_late() {
        let o = osaka();
        let done = SetupState {
            batch_payer_deployed: true,
            ..Default::default()
        };
        // Five monthly mandates due on the 1st..5th.
        let ms: Vec<Mandate> = (0..5)
            .map(|i| m(i, DAY0 + i as i64, Every::Days(30), 6))
            .collect();
        let none = run_with(&ms, &facts(5), &o, done, 0);
        assert_eq!(none.recommendation, Recommendation::DontBatch);
        let aligned = run_with(&ms, &facts(5), &o, done, 4);
        assert_eq!(aligned.slots.len(), 6);
        assert!(matches!(
            aligned.recommendation,
            Recommendation::Batch { .. }
        ));
        for s in &aligned.slots {
            for &i in &s.payments {
                assert!(aligned.payments[i].due >= s.day, "never paid late");
                assert!(aligned.payments[i].due <= s.day + 4);
            }
        }
    }

    #[test]
    fn payees_with_code_go_plain() {
        let o = osaka();
        let mut f = facts(5);
        f[0].has_code = true;
        let p = run(&same_day(5, 20), &f, &o, SetupState::default());
        let bp = p.mode(Mode::BatchPayer);
        for s in &bp.slots {
            assert!(
                s.batches
                    .iter()
                    .flatten()
                    .all(|&i| p.payments[i].mandate != 0)
            );
            assert!(s.plain.iter().any(|&i| p.payments[i].mandate == 0));
        }
        assert!(p.notes.iter().any(|n| n.contains("m0")));
    }

    #[test]
    fn new_accounts_go_plain_on_osaka_but_batch_under_8037() {
        let mut f = facts(4);
        for x in &mut f {
            x.exists = false;
        }
        let done = SetupState {
            batch_payer_deployed: true,
            executor_deployed: true,
            delegated: true,
        };
        let o = run(&same_day(4, 3), &f, &osaka(), done);
        let first = &o.mode(Mode::BatchPayer).slots[0];
        assert!(
            first.batches.is_empty(),
            "creating accounts in a batch costs 25k more on osaka"
        );
        assert_eq!(o.mode(Mode::BatchPayer).slots[1].batches[0].len(), 4);

        let s = run(&same_day(4, 3), &f, &sepolia(), done);
        let first = &s.mode(Mode::BatchPayer).slots[0];
        assert_eq!(
            first.batches[0].len(),
            4,
            "8037 charges creation either way"
        );
        // Only the first payment to each payee creates its account.
        assert_eq!(s.payments.iter().filter(|x| x.creates_account).count(), 4);
    }

    #[test]
    fn two_mandates_to_one_new_payee_create_it_once() {
        let mut ms = same_day(2, 2);
        ms[1].payee = ms[0].payee.clone();
        let f = vec![
            PayeeFacts {
                address: Address::with_last_byte(9),
                has_code: false,
                exists: false,
            };
            2
        ];
        let p = run(&ms, &f, &sepolia(), SetupState::default());
        assert_eq!(p.payments.iter().filter(|x| x.creates_account).count(), 1);
    }

    #[test]
    fn limits_split_a_huge_day_into_several_batches() {
        let o = osaka();
        let lim = limits(&o, 25);
        // osaka: 25% of 60M = 15M binds before 95% of 2^24.
        assert_eq!(lim.regular, 15_000_000);
        let cap = max_batch(&o.batch_payer, &lim);
        assert_eq!(cap, (15_000_000 - 22_369) / 10_150);
        let k = 2_000;
        let ms = same_day(k, 1);
        let p = run(&ms, &facts(k), &o, SetupState::default());
        let s = &p.mode(Mode::BatchPayer).slots[0];
        assert_eq!(s.batches.len(), k.div_ceil(cap));
        for b in &s.batches {
            let gas = o.batch_payer.fixed + b.len() as u64 * o.batch_payer.per_existing;
            assert!(gas <= lim.regular);
            assert!(calldata_len(b.len()) <= TXPOOL_MAX_TX_BYTES);
        }
        assert!(p.notes.iter().any(|n| n.contains("more than one batch")));
    }

    #[test]
    fn eip_8037_state_gas_is_outside_the_tx_cap_but_inside_the_block_share() {
        let s = sepolia();
        let lim = limits(&s, 25);
        assert_eq!(lim.regular, TX_GAS_CAP / 100 * 95);
        assert_eq!(lim.total, 199_804_689 / 100 * 25);
        // 400 new payees: ~5.1M regular (under the cap) but ~78.6M in total, so the block
        // share (~50M) is what splits it.
        let k = 400;
        let mut f = facts(k);
        for x in &mut f {
            x.exists = false;
        }
        let p = run(&same_day(k, 1), &f, &s, SetupState::default());
        let day = &p.mode(Mode::BatchPayer).slots[0];
        assert_eq!(day.batches.len(), 2);
        for b in &day.batches {
            assert!(s.batch_payer.fixed + b.len() as u64 * s.batch_payer.per_new <= lim.total);
        }
    }

    #[test]
    fn a_huge_block_still_leaves_the_tx_cap_and_size_limit() {
        let mut big = sepolia();
        big.block_gas_limit = u64::MAX / 200;
        let lim = limits(&big, 100);
        let cap = max_batch(&big.batch_payer, &lim);
        assert!(calldata_len(cap) <= TXPOOL_MAX_TX_BYTES);
        assert!(cap <= (TX_GAS_CAP as usize) / 12_850);
    }

    #[test]
    fn already_paid_cycles_and_finished_setup_are_not_counted() {
        let o = osaka();
        let ms = same_day(5, 15);
        let paid = vec![15; 5];
        let p = plan(&PlanInput {
            mandates: &ms,
            payees: &facts(5),
            paid: &paid,
            profile: &o,
            setup: SetupState::default(),
            align_days: 0,
            block_share_pct: 25,
        });
        assert_eq!(p.recommendation, Recommendation::NothingToPay);
        let paid = vec![10; 5];
        let p = plan(&PlanInput {
            mandates: &ms,
            payees: &facts(5),
            paid: &paid,
            profile: &o,
            setup: SetupState {
                batch_payer_deployed: true,
                ..Default::default()
            },
            align_days: 0,
            block_share_pct: 25,
        });
        assert_eq!(p.payments.len(), 25);
        assert_eq!(p.mode(Mode::BatchPayer).setup_gas, 0);
        assert_eq!(p.mode(Mode::BatchPayer).break_even_slot, Some(1));
    }

    #[test]
    fn delegation_setup_includes_the_shared_executor_only_if_missing() {
        let s = sepolia();
        let ms = same_day(3, 1);
        let p = run(&ms, &facts(3), &s, SetupState::default());
        assert_eq!(
            p.mode(Mode::Delegated).setup_gas,
            s.executor.setup + s.executor.shared_deploy
        );
        let p = run(
            &ms,
            &facts(3),
            &s,
            SetupState {
                executor_deployed: true,
                ..Default::default()
            },
        );
        assert_eq!(p.mode(Mode::Delegated).setup_gas, s.executor.setup);
    }
}
