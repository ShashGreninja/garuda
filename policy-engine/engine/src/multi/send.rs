//! f020203. Broadcasting a run's transactions and watching them until each has an outcome.
//!
//! One account's nonces are strictly ordered, so chunks can't be made independent at the
//! protocol level without extra accounts or a bundler (D48). What this module guarantees:
//! - A transaction that **reverts** never blocks another: it still uses its nonce.
//! - A transaction that **fails to broadcast** never leaves a gap: its nonce is reused by the
//!   next one, so later transactions are not stuck behind a nonce that will never be mined.
//! - A transaction that is **stuck** (unmined after `STUCK_BLOCKS`, or priced under the
//!   base fee) is reported with what it blocks, and the user chooses each time: speed it up
//!   (same nonce and contents, fees +12.5%), wait, cancel it (0-ETH self-send at its nonce),
//!   or stop watching.
//!
//! The user is asked through `Operator`, so tests can answer without a terminal.

use std::time::Duration;

use alloy_primitives::{Address, B256, U256};
use anyhow::Result;

use crate::batch::abi::{ChunkOutcome, chunk_outcome};
use crate::batch::chain::{Chain, Log, Tx};
use crate::types::Receipt;

/// Blocks a transaction may wait before it counts as stuck (about 36 s on Sepolia).
pub const STUCK_BLOCKS: u64 = 3;
/// A replacement raises both fees by 12.5%. geth refuses one that doesn't raise both the
/// max fee and the priority fee by at least 10% ("replacement transaction underpriced"),
/// and other clients have similar rules; the extra 2.5% is margin for rounding.
pub const BUMP_NUM: u64 = 9;
pub const BUMP_DEN: u64 = 8;
/// After this many RPC errors in a row the watch stops; outcomes stay unknown.
const MAX_RPC_ERRORS: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fees {
    pub max_fee: U256,
    pub tip: U256,
}

fn up(x: U256) -> U256 {
    (x * U256::from(BUMP_NUM)).div_ceil(U256::from(BUMP_DEN))
}

/// The fees for a replacement: at least +12.5% on both, the tip at least what the node now
/// suggests, and the max fee at least twice the current base fee plus the tip, so the
/// replacement can be mined and not just accepted.
pub fn bump(old: Fees, base_fee: U256, suggested_tip: U256) -> Fees {
    let tip = up(old.tip).max(suggested_tip);
    let max_fee = up(old.max_fee).max(base_fee.saturating_mul(U256::from(2u64)) + tip);
    Fees { max_fee, tip }
}

pub fn is_stuck(watch_from: u64, block: u64, max_fee: U256, base_fee: U256) -> bool {
    block >= watch_from + STUCK_BLOCKS || base_fee > max_fee
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A `payChunk` call; its logs come from `emitter` under `chunk_id`.
    Chunk { emitter: Address, chunk_id: B256 },
    /// A plain transfer.
    Single,
}

/// One transaction of the run, ready to sign.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    /// `C1`, `C2` (chunks) or `S1`, `S2` (separate transactions).
    pub label: String,
    pub kind: Kind,
    /// Indices of the run's payments it carries, in list order.
    pub items: Vec<usize>,
    pub to: Address,
    pub data: Vec<u8>,
    pub value: U256,
    pub gas_limit: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Queued,
    Broadcast,
    Mined { receipt: Receipt, logs: Vec<Log> },
    Cancelled { hash: String },
    NotSent(String),
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tracked {
    pub planned: Planned,
    pub nonce: Option<u64>,
    /// Every version broadcast at this nonce (original, then speed-ups).
    pub hashes: Vec<String>,
    pub cancel_hashes: Vec<String>,
    pub fees: Fees,
    pub watch_from: u64,
    pub status: Status,
}

pub enum OnBroadcastError {
    Retry,
    Skip,
    StopAll,
}

pub enum OnStuck {
    SpeedUp,
    Wait,
    Cancel,
    StopWatching,
}

pub struct StuckInfo<'a> {
    pub label: &'a str,
    pub nonce: u64,
    pub blocks_waited: u64,
    pub base_fee: U256,
    /// The transaction's gas limit, to turn the per-gas fees into whole ones.
    pub gas: u64,
    pub current: Fees,
    pub proposed: Fees,
    /// Most the speed-up can add to this transaction's gas cost.
    pub extra_cost_wei: U256,
    /// Transactions with later nonces that can't be mined until this one is.
    pub behind: Vec<&'a str>,
}

pub trait Operator {
    fn broadcast_failed(&mut self, label: &str, err: &anyhow::Error) -> Result<OnBroadcastError>;
    fn stuck(&mut self, info: &StuckInfo) -> Result<OnStuck>;
    fn note(&mut self, line: &str);
    /// Called once per watch loop (tests mine blocks here).
    fn tick(&mut self) {}
    fn poll_interval(&self) -> Duration {
        Duration::from_secs(2)
    }
}

fn tx<'a>(t: &'a Planned, from: Address, account: &'a str, max_fee: U256) -> Tx<'a> {
    Tx {
        to: Some(t.to),
        data: &t.data,
        value: t.value,
        from,
        account,
        gas_limit: t.gas_limit,
        max_fee,
        auth: None,
    }
}

/// Broadcasts every planned transaction, then watches them until each has an outcome or the
/// user stops watching. Ledger entries must already be reserved (write-ahead).
pub fn execute(
    c: &Chain,
    from: Address,
    account: &str,
    planned: Vec<Planned>,
    fees: Fees,
    op: &mut dyn Operator,
) -> Result<Vec<Tracked>> {
    let mut ts: Vec<Tracked> = planned
        .into_iter()
        .map(|p| Tracked {
            planned: p,
            nonce: None,
            hashes: vec![],
            cancel_hashes: vec![],
            fees,
            watch_from: 0,
            status: Status::Queued,
        })
        .collect();

    let mut next = c.pending_nonce(from)?;
    let latest = c.nonce(from)?;
    if next > latest {
        op.note(&format!(
            "Note: {} earlier transaction(s) from this wallet are still pending; these will queue behind them.",
            next - latest
        ));
    }
    let mut stop = false;
    for t in ts.iter_mut() {
        if stop {
            t.status = Status::NotSent("not sent: you stopped sending".into());
            continue;
        }
        loop {
            match c.send_async(&tx(&t.planned, from, account, fees.max_fee), next, fees.tip) {
                Ok(h) => {
                    op.note(&format!(
                        "Broadcast {} (nonce {next}): {h}",
                        t.planned.label
                    ));
                    t.nonce = Some(next);
                    t.hashes.push(h);
                    t.watch_from = c.block_number().unwrap_or(0);
                    t.status = Status::Broadcast;
                    next += 1;
                    break;
                }
                Err(e) => {
                    // cast can fail after the node took the transaction; then the nonce is used.
                    if c.pending_nonce(from).is_ok_and(|n| n > next) {
                        t.nonce = Some(next);
                        t.status = Status::Unknown(format!(
                            "cast reported an error but the node accepted a transaction at nonce {next}; check it on a block explorer"
                        ));
                        next += 1;
                        break;
                    }
                    match op.broadcast_failed(&t.planned.label, &e)? {
                        OnBroadcastError::Retry => continue,
                        OnBroadcastError::Skip => {
                            t.status = Status::NotSent(format!("not sent: {e:#}"));
                            break;
                        }
                        OnBroadcastError::StopAll => {
                            t.status = Status::NotSent(format!("not sent: {e:#}"));
                            stop = true;
                            break;
                        }
                    }
                }
            }
        }
    }
    watch(c, from, account, &mut ts, op)?;
    Ok(ts)
}

fn watch(
    c: &Chain,
    from: Address,
    account: &str,
    ts: &mut [Tracked],
    op: &mut dyn Operator,
) -> Result<()> {
    let mut errors = 0u32;
    loop {
        op.tick();
        if let Err(e) = poll_receipts(c, ts, op) {
            errors += 1;
            op.note(&format!("Could not read receipts ({e:#}); retrying."));
            if errors >= MAX_RPC_ERRORS {
                give_up(
                    ts,
                    "the RPC kept failing while watching; check it on a block explorer",
                );
                return Ok(());
            }
            std::thread::sleep(op.poll_interval());
            continue;
        }
        errors = 0;
        let Some(head) = ts
            .iter()
            .enumerate()
            .filter(|(_, t)| t.status == Status::Broadcast)
            .min_by_key(|(_, t)| t.nonce)
            .map(|(i, _)| i)
        else {
            return Ok(());
        };
        let (block, base) = match (c.block_number(), c.base_fee()) {
            (Ok(b), Ok(f)) => (b, f),
            _ => {
                std::thread::sleep(op.poll_interval());
                continue;
            }
        };
        let t = &ts[head];
        if is_stuck(t.watch_from, block, t.fees.max_fee, base) {
            let proposed = bump(t.fees, base, c.priority_fee().unwrap_or(t.fees.tip));
            let extra = U256::from(t.planned.gas_limit)
                .saturating_mul(proposed.max_fee.saturating_sub(t.fees.max_fee));
            let behind: Vec<&str> = ts
                .iter()
                .filter(|o| o.status == Status::Broadcast && o.nonce > t.nonce)
                .map(|o| o.planned.label.as_str())
                .collect();
            let nonce = t.nonce.expect("broadcast transactions have a nonce");
            let choice = op.stuck(&StuckInfo {
                label: &t.planned.label,
                nonce,
                blocks_waited: block.saturating_sub(t.watch_from),
                base_fee: base,
                gas: t.planned.gas_limit,
                current: t.fees,
                proposed,
                extra_cost_wei: extra,
                behind,
            })?;
            let t = &mut ts[head];
            match choice {
                OnStuck::SpeedUp => {
                    match c.send_async(
                        &tx(&t.planned, from, account, proposed.max_fee),
                        nonce,
                        proposed.tip,
                    ) {
                        Ok(h) => {
                            op.note(&format!("Sped up {}: {h}", t.planned.label));
                            t.hashes.push(h);
                            t.fees = proposed;
                        }
                        Err(e) => {
                            op.note(&format!("Speed-up of {} failed: {e:#}", t.planned.label))
                        }
                    }
                }
                OnStuck::Cancel => {
                    let gas = c.estimate(from, &[], U256::ZERO, from).unwrap_or(21_000);
                    let cancel = Tx {
                        to: Some(from),
                        data: &[],
                        value: U256::ZERO,
                        from,
                        account,
                        gas_limit: gas + gas / 10,
                        max_fee: proposed.max_fee,
                        auth: None,
                    };
                    match c.send_async(&cancel, nonce, proposed.tip) {
                        Ok(h) => {
                            op.note(&format!(
                                "Cancelling {} with a 0-ETH self-send at nonce {nonce}: {h}",
                                t.planned.label
                            ));
                            t.cancel_hashes.push(h);
                            t.fees = proposed;
                        }
                        Err(e) => op.note(&format!("Cancel of {} failed: {e:#}", t.planned.label)),
                    }
                }
                OnStuck::Wait => {}
                OnStuck::StopWatching => {
                    give_up(
                        ts,
                        "still pending when you stopped watching; it may still be mined, so it keeps counting toward weekly caps",
                    );
                    return Ok(());
                }
            }
            ts[head].watch_from = block;
        }
        std::thread::sleep(op.poll_interval());
    }
}

fn poll_receipts(c: &Chain, ts: &mut [Tracked], op: &mut dyn Operator) -> Result<()> {
    for t in ts.iter_mut().filter(|t| t.status == Status::Broadcast) {
        for h in t.cancel_hashes.clone() {
            if c.receipt_with_logs(&h)?.is_some() {
                op.note(&format!("{} was cancelled ({h}).", t.planned.label));
                t.status = Status::Cancelled { hash: h };
                break;
            }
        }
        if t.status != Status::Broadcast {
            continue;
        }
        for h in t.hashes.clone() {
            if let Some((receipt, logs)) = c.receipt_with_logs(&h)? {
                op.note(&format!(
                    "{} mined in block {} ({}).",
                    t.planned.label,
                    receipt.block,
                    if receipt.success {
                        "success"
                    } else {
                        "reverted"
                    }
                ));
                t.status = Status::Mined { receipt, logs };
                break;
            }
        }
    }
    Ok(())
}

fn give_up(ts: &mut [Tracked], why: &str) {
    for t in ts.iter_mut().filter(|t| t.status == Status::Broadcast) {
        t.status = Status::Unknown(why.to_string());
    }
}

/// What happened to one payment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Paid {
        hash: String,
    },
    Failed {
        hash: String,
        why: String,
    },
    Cancelled {
        hash: String,
    },
    NotSent(String),
    /// Ledger entry stays pending: it may still be or have been paid.
    Unknown(String),
}

impl Outcome {
    pub fn is_paid(&self) -> bool {
        matches!(self, Outcome::Paid { .. })
    }
}

/// Per-payment outcomes, indexed like the run's payments.
pub fn outcomes(ts: &[Tracked], n: usize) -> Vec<Outcome> {
    let mut out = vec![Outcome::NotSent("not planned".into()); n];
    for t in ts {
        let items = &t.planned.items;
        match &t.status {
            Status::Mined { receipt, logs } => {
                let hash = receipt.tx_hash.clone();
                match (&t.planned.kind, receipt.success) {
                    (_, false) => {
                        let why = match t.planned.kind {
                            Kind::Chunk { .. } => format!(
                                "chunk {} reverted: nothing in it was paid",
                                t.planned.label
                            ),
                            Kind::Single => "transaction reverted".to_string(),
                        };
                        for &i in items {
                            out[i] = Outcome::Failed {
                                hash: hash.clone(),
                                why: why.clone(),
                            };
                        }
                    }
                    (Kind::Single, true) => {
                        for &i in items {
                            out[i] = Outcome::Paid { hash: hash.clone() };
                        }
                    }
                    (Kind::Chunk { emitter, chunk_id }, true) => {
                        match chunk_outcome(logs, *emitter, *chunk_id) {
                            Some(ChunkOutcome { paid, failed, .. })
                                if paid + failed.len() as u64 == items.len() as u64 =>
                            {
                                for (k, &i) in items.iter().enumerate() {
                                    out[i] = if failed.contains(&(k as u64)) {
                                        Outcome::Failed {
                                            hash: hash.clone(),
                                            why: "skipped by the contract; its ETH was refunded"
                                                .into(),
                                        }
                                    } else {
                                        Outcome::Paid { hash: hash.clone() }
                                    };
                                }
                            }
                            _ => {
                                for &i in items {
                                    out[i] = Outcome::Unknown(format!(
                                        "chunk {} was mined ({hash}) but its logs don't match the chunk; check it on a block explorer",
                                        t.planned.label
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            Status::Cancelled { hash } => {
                for &i in items {
                    out[i] = Outcome::Cancelled { hash: hash.clone() };
                }
            }
            Status::NotSent(why) => {
                for &i in items {
                    out[i] = Outcome::NotSent(why.clone());
                }
            }
            Status::Unknown(why) => {
                for &i in items {
                    out[i] = Outcome::Unknown(why.clone());
                }
            }
            Status::Queued | Status::Broadcast => {
                for &i in items {
                    out[i] = Outcome::Unknown("never confirmed".into());
                }
            }
        }
    }
    out
}

/// The receipt a ledger entry settles with, or None to leave it pending.
pub fn ledger_receipt(o: &Outcome) -> Option<Receipt> {
    let r = |hash: &str, success: bool| Receipt {
        tx_hash: hash.to_string(),
        block: 0,
        gas_used: 0,
        gas_price_wei: None,
        success,
        raw: None,
    };
    match o {
        Outcome::Paid { hash } => Some(r(hash, true)),
        Outcome::Failed { hash, .. } | Outcome::Cancelled { hash } => Some(r(hash, false)),
        Outcome::NotSent(_) => Some(r("not-sent", false)),
        Outcome::Unknown(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::abi::{CHUNK_PAID_SIG, PAYMENT_FAILED_SIG};
    use alloy_primitives::keccak256;

    fn gwei(n: u64) -> U256 {
        U256::from(n) * U256::from(1_000_000_000u64)
    }

    #[test]
    fn bump_raises_both_fees_by_at_least_twelve_and_a_half_percent() {
        let old = Fees {
            max_fee: gwei(8),
            tip: gwei(1),
        };
        let b = bump(old, gwei(1), U256::ZERO);
        assert_eq!(b.tip, U256::from(1_125_000_000u64));
        assert_eq!(b.max_fee, gwei(9));
        // Odd wei round up, so the bump is never under 12.5%.
        let b = bump(
            Fees {
                max_fee: U256::from(9u64),
                tip: U256::from(1u64),
            },
            U256::ZERO,
            U256::ZERO,
        );
        assert_eq!(b.tip, U256::from(2u64));
        assert_eq!(b.max_fee, U256::from(11u64));
        // A base fee spike: the max fee follows it, so the replacement can be mined.
        let b = bump(old, gwei(10), gwei(3));
        assert_eq!(b.tip, gwei(3));
        assert_eq!(b.max_fee, gwei(23));
        // Each step clears geth's 10% rule.
        for x in [b.tip, b.max_fee] {
            assert!(x * U256::from(10u64) >= old.tip.min(old.max_fee) * U256::from(11u64));
        }
    }

    #[test]
    fn stuck_after_three_blocks_or_under_the_base_fee() {
        assert!(!is_stuck(100, 102, gwei(2), gwei(1)));
        assert!(is_stuck(100, 103, gwei(2), gwei(1)));
        assert!(is_stuck(100, 100, gwei(2), gwei(3)));
    }

    fn mined(kind: Kind, items: Vec<usize>, success: bool, logs: Vec<Log>) -> Tracked {
        Tracked {
            planned: Planned {
                label: "C1".into(),
                kind,
                items,
                to: Address::ZERO,
                data: vec![],
                value: U256::ZERO,
                gas_limit: 0,
            },
            nonce: Some(0),
            hashes: vec!["0xh".into()],
            cancel_hashes: vec![],
            fees: Fees {
                max_fee: U256::ZERO,
                tip: U256::ZERO,
            },
            watch_from: 0,
            status: Status::Mined {
                receipt: Receipt {
                    tx_hash: "0xh".into(),
                    block: 1,
                    gas_used: 1,
                    gas_price_wei: None,
                    success,
                    raw: None,
                },
                logs,
            },
        }
    }

    #[test]
    fn outcomes_per_payment_for_every_kind_of_result() {
        let emitter = Address::with_last_byte(9);
        let chunk_id = B256::with_last_byte(1);
        let kind = Kind::Chunk { emitter, chunk_id };
        let words = |ws: &[u64]| -> Vec<u8> {
            ws.iter()
                .flat_map(|w| U256::from(*w).to_be_bytes::<32>())
                .collect()
        };
        let logs = vec![
            Log {
                address: emitter,
                topics: vec![keccak256(PAYMENT_FAILED_SIG.as_bytes()), chunk_id],
                data: words(&[1, 0, 5]),
            },
            Log {
                address: emitter,
                topics: vec![keccak256(CHUNK_PAID_SIG.as_bytes()), chunk_id],
                data: words(&[2, 1, 5]),
            },
        ];
        // B.2 chunk: payment 1 (list index 1 -> run payment 3) skipped.
        let o = outcomes(&[mined(kind.clone(), vec![0, 3, 4], true, logs)], 5);
        assert!(o[0].is_paid() && o[4].is_paid());
        assert!(matches!(&o[3], Outcome::Failed { why, .. } if why.contains("refunded")));
        assert!(matches!(&o[1], Outcome::NotSent(_)));
        // Reverted chunk: everyone in it failed.
        let o = outcomes(&[mined(kind.clone(), vec![0, 1], false, vec![])], 2);
        assert!(o.iter().all(|x| matches!(x, Outcome::Failed { .. })));
        // Mined but no matching logs: unknown, never "paid".
        let o = outcomes(&[mined(kind, vec![0, 1], true, vec![])], 2);
        assert!(o.iter().all(|x| matches!(x, Outcome::Unknown(_))));
        // Plain transfers.
        let o = outcomes(&[mined(Kind::Single, vec![0], true, vec![])], 1);
        assert!(o[0].is_paid());
        assert_eq!(ledger_receipt(&o[0]).map(|r| r.success), Some(true));
        assert_eq!(
            ledger_receipt(&Outcome::Unknown("x".into())),
            None,
            "unknown stays pending"
        );
        assert_eq!(
            ledger_receipt(&Outcome::NotSent("x".into())).map(|r| r.success),
            Some(false)
        );
    }
}
