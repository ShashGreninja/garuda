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

use alloy_primitives::Address;

use super::profile::{GasProfile, TX_GAS_CAP, TXPOOL_MAX_TX_BYTES};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    BatchPayer,
    Delegated,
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
