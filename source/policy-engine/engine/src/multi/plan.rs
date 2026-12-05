//! development. The pure decider for a one-off multi-payee `pay` run: which payments go into
//! which chunk, which go as separate transactions, and what that costs against sending
//! everything separately. No I/O; `multi::flow` feeds it chain facts and a gas profile.
//!
//! Rules (D46):
//! - The user's mode decides *what fails together*. The decider only picks the cheapest way
//!   to send that keeps that promise, and reports when another mode would be cheaper.
//! - Payees with code are always separate transactions (they may need more than the
//!   2300-gas stipend batching forwards), in every mode.
//! - A batch of one is never sent: one plain transfer has the same failure behaviour and
//!   costs less.
//! - Chunks are as large as the per-transaction limits allow (fewest chunks = least fixed
//!   gas). Mode B must fit in one transaction, or the run is refused.

use crate::batch::abi::pay_chunk_calldata_len;
use crate::batch::plan::Limits;

use super::settings::{Method, Mode};
use crate::batch::profile::GasProfile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fact {
    pub has_code: bool,
    pub creates_account: bool,
}

/// Gas numbers the decider prices with, for one batching method on one chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Costs {
    pub plain_existing: u64,
    pub plain_new: u64,
    pub fixed: u64,
    pub per_existing: u64,
    pub per_new: u64,
    /// The part of `per_new` that is EIP-8037 state gas (outside the 2^24 cap).
    pub state_gas_new: u64,
    /// One-time setup still to be paid (0 once set up).
    pub setup: u64,
}

impl Costs {
    fn plain(&self, f: Fact) -> u64 {
        if f.creates_account {
            self.plain_new
        } else {
            self.plain_existing
        }
    }

    fn batched(&self, f: Fact) -> u64 {
        if f.creates_account {
            self.per_new
        } else {
            self.per_existing
        }
    }

    fn regular(&self, f: Fact) -> u64 {
        if f.creates_account {
            self.per_new.saturating_sub(self.state_gas_new)
        } else {
            self.per_existing
        }
    }
}

/// Why a payment goes as its own transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Single {
    /// Mode A.
    Separate,
    /// The payee has code (a contract, or a 7702-delegated wallet).
    HasCode,
    /// It would be the only payment in its chunk.
    Alone,
}

impl Single {
    pub fn reason(self) -> &'static str {
        match self {
            Single::Separate => "mode A",
            Single::HasCode => "payee has code: always sent on its own",
            Single::Alone => {
                "only one payment to batch: a plain transfer is cheaper and fails the same way"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub mode: Mode,
    /// Payment indices per chunk, in file order.
    pub chunks: Vec<Vec<usize>>,
    /// Payments sent as separate transactions, in file order.
    pub singles: Vec<(usize, Single)>,
    /// Estimated gas for this plan, setup included.
    pub gas: u64,
    pub setup_gas: u64,
    /// Estimated gas if every payment were sent separately (mode A).
    pub gas_separate: u64,
}

/// Mode B, but the batchable payments don't fit in one transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DoesNotFit {
    pub batchable: usize,
    pub chunks_needed: usize,
}

pub fn decide(
    mode: Mode,
    facts: &[Fact],
    costs: &Costs,
    lim: &Limits,
) -> Result<Decision, DoesNotFit> {
    let gas_separate: u64 = facts.iter().map(|f| costs.plain(*f)).sum();
    let mut singles = Vec::new();
    let mut batchable = Vec::new();
    for (i, f) in facts.iter().enumerate() {
        if mode == Mode::Separate {
            singles.push((i, Single::Separate));
        } else if f.has_code {
            singles.push((i, Single::HasCode));
        } else {
            batchable.push(i);
        }
    }

    // Fewest chunks: fill each one up to the limits, in file order.
    let mut chunks: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let (mut reg, mut tot) = (costs.fixed, costs.fixed);
    for &i in &batchable {
        let (r, t) = (costs.regular(facts[i]), costs.batched(facts[i]));
        let fits = reg + r <= lim.regular
            && tot + t <= lim.total
            && pay_chunk_calldata_len(cur.len() + 1) <= lim.calldata;
        if !fits && !cur.is_empty() {
            chunks.push(std::mem::take(&mut cur));
            (reg, tot) = (costs.fixed, costs.fixed);
        }
        cur.push(i);
        reg += r;
        tot += t;
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    if mode == Mode::AllOrNothing && chunks.len() > 1 {
        return Err(DoesNotFit {
            batchable: batchable.len(),
            chunks_needed: chunks.len(),
        });
    }
    chunks.retain(|c| {
        if c.len() == 1 {
            singles.push((c[0], Single::Alone));
            false
        } else {
            true
        }
    });
    singles.sort_by_key(|(i, _)| *i);

    let setup_gas = if chunks.is_empty() { 0 } else { costs.setup };
    let gas = setup_gas
        + chunks
            .iter()
            .map(|c| costs.fixed + c.iter().map(|&i| costs.batched(facts[i])).sum::<u64>())
            .sum::<u64>()
        + singles
            .iter()
            .map(|(i, _)| costs.plain(facts[*i]))
            .sum::<u64>();
    Ok(Decision {
        mode,
        chunks,
        singles,
        gas,
        setup_gas,
        gas_separate,
    })
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Batching as planned saves this much gas over mode A.
    Saves(u64),
    /// Mode A would be cheaper by this much.
    CostsMore(u64),
    Same,
}

/// `payChunk` does a little more than `pay` (the value is summed before paying, a bytes32
/// and a bool more calldata, a `ChunkPaid` log), and calibration measures `pay`. These are
/// rounded up from forge's gas report. The live estimate is what gets signed.
pub const CHUNK_EXTRA_FIXED: u64 = 3_000;

pub const CHUNK_EXTRA_PER_PAYEE: u64 = 300;

#[cfg(test)]
impl Decision {
    pub fn verdict(&self) -> Verdict {
        match self.gas.cmp(&self.gas_separate) {
            std::cmp::Ordering::Less => Verdict::Saves(self.gas_separate - self.gas),
            std::cmp::Ordering::Greater => Verdict::CostsMore(self.gas - self.gas_separate),
            std::cmp::Ordering::Equal => Verdict::Same,
        }
    }
}

impl Costs {
    /// A saved gas profile's numbers for `method` (the mode prompt's estimate when the
    /// BatchPayer isn't deployed yet, D133).
    pub fn from_profile(p: &GasProfile, method: Method, setup_needed: bool) -> Costs {
        let c = match method {
            Method::Contract => &p.batch_payer,
            Method::Delegated => &p.executor,
        };
        Costs {
            plain_existing: p.plain_existing,
            plain_new: p.plain_new,
            fixed: c.fixed + CHUNK_EXTRA_FIXED,
            per_existing: c.per_existing + CHUNK_EXTRA_PER_PAYEE,
            per_new: c.per_new + CHUNK_EXTRA_PER_PAYEE,
            state_gas_new: p.account_creation_state_gas(),
            setup: if setup_needed {
                c.setup + c.shared_deploy
            } else {
                0
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::plan::limits;
    use crate::batch::profile::tests::{osaka, sepolia};

    fn eoa(n: usize) -> Vec<Fact> {
        vec![
            Fact {
                has_code: false,
                creates_account: false
            };
            n
        ]
    }

    fn costs(setup_needed: bool) -> (Costs, Limits) {
        let p = osaka();
        (
            Costs::from_profile(&p, Method::Contract, setup_needed),
            limits(&p, 25),
        )
    }

    #[test]
    fn mode_a_sends_everything_separately() {
        let (c, l) = costs(false);
        let d = decide(Mode::Separate, &eoa(5), &c, &l).unwrap();
        assert!(d.chunks.is_empty());
        assert_eq!(d.singles.len(), 5);
        assert_eq!(d.gas, d.gas_separate);
        assert_eq!(d.gas, 5 * 21_000);
        assert_eq!(d.verdict(), Verdict::Same);
    }

    #[test]
    fn every_batched_mode_puts_ten_existing_payees_in_one_chunk() {
        let (c, l) = costs(false);
        for mode in [Mode::AllOrNothing, Mode::PerChunk, Mode::PerPayment] {
            let d = decide(mode, &eoa(10), &c, &l).unwrap();
            assert_eq!(d.chunks, vec![(0..10).collect::<Vec<_>>()]);
            assert!(d.singles.is_empty());
            assert!(matches!(d.verdict(), Verdict::Saves(_)));
        }
    }

    #[test]
    fn break_even_is_three_payees_once_set_up() {
        let (c, l) = costs(false);
        let two = decide(Mode::AllOrNothing, &eoa(2), &c, &l).unwrap();
        assert!(matches!(two.verdict(), Verdict::CostsMore(_)));
        let three = decide(Mode::AllOrNothing, &eoa(3), &c, &l).unwrap();
        assert!(matches!(three.verdict(), Verdict::Saves(_)));
    }

    #[test]
    fn first_run_counts_the_setup() {
        let (c, l) = costs(true);
        let d = decide(Mode::AllOrNothing, &eoa(10), &c, &l).unwrap();
        assert_eq!(d.setup_gas, osaka().batch_payer.setup);
        // A ~288k deploy is not recovered by one run of ten payees.
        assert!(matches!(d.verdict(), Verdict::CostsMore(_)));
        // Nothing to set up when nothing is batched.
        let one = decide(Mode::AllOrNothing, &eoa(1), &c, &l).unwrap();
        assert_eq!(one.setup_gas, 0);
    }

    #[test]
    fn payees_with_code_and_lone_payments_go_separately() {
        let (c, l) = costs(false);
        let mut f = eoa(3);
        f[1].has_code = true;
        let d = decide(Mode::PerPayment, &f, &c, &l).unwrap();
        assert_eq!(d.chunks, vec![vec![0, 2]]);
        assert_eq!(d.singles, vec![(1, Single::HasCode)]);
        f[2].has_code = true;
        let d = decide(Mode::AllOrNothing, &f, &c, &l).unwrap();
        assert!(d.chunks.is_empty());
        assert_eq!(
            d.singles,
            vec![
                (0, Single::Alone),
                (1, Single::HasCode),
                (2, Single::HasCode)
            ]
        );
    }

    #[test]
    fn a_hundred_payees_fit_one_transaction_on_both_chains() {
        for p in [osaka(), sepolia()] {
            let l = limits(&p, 25);
            let c = Costs::from_profile(&p, Method::Contract, false);
            let mut f = eoa(100);
            for x in &mut f {
                x.creates_account = true;
            }
            let d = decide(Mode::AllOrNothing, &f, &c, &l).unwrap();
            assert_eq!(d.chunks.len(), 1, "chain {}", p.chain_id);
            assert_eq!(d.chunks[0].len(), 100);
        }
    }

    #[test]
    fn too_big_for_one_transaction_refuses_b_and_chunks_b1_b2() {
        let (c, _) = costs(false);
        // Tight limits: room for 4 payees per transaction.
        let l = Limits {
            regular: c.fixed + 4 * c.per_existing,
            total: u64::MAX,
            calldata: u64::MAX,
        };
        assert_eq!(
            decide(Mode::AllOrNothing, &eoa(9), &c, &l),
            Err(DoesNotFit {
                batchable: 9,
                chunks_needed: 3
            })
        );
        let d = decide(Mode::PerChunk, &eoa(9), &c, &l).unwrap();
        assert_eq!(d.chunks, vec![vec![0, 1, 2, 3], vec![4, 5, 6, 7]]);
        // The ninth would be alone in its chunk: sent plain instead.
        assert_eq!(d.singles, vec![(8, Single::Alone)]);
        let d = decide(Mode::PerPayment, &eoa(8), &c, &l).unwrap();
        assert_eq!(d.chunks.len(), 2);
    }

    #[test]
    fn new_accounts_under_osaka_still_batch_but_the_verdict_says_so() {
        let (c, l) = costs(false);
        let mut f = eoa(3);
        for x in &mut f {
            x.creates_account = true;
        }
        // Under osaka a new account costs 25k more inside a contract call, so batching
        // three new payees costs more than sending them; the mode is kept, the screen warns.
        let d = decide(Mode::AllOrNothing, &f, &c, &l).unwrap();
        assert_eq!(d.chunks.len(), 1);
        assert!(matches!(d.verdict(), Verdict::CostsMore(_)));
    }
}
