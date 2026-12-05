//! development. Pieces of a multi-payee run that the daemon's batch path (`daemon/batch.rs`) shares:
//! the on-chain chunk id and the costs of plain transfers for mode A.

use alloy_primitives::{B256, keccak256};

use crate::batch::plan::Limits;

use super::plan::Costs;

/// The bytes32 a chunk is logged under on chain.
pub fn chunk_id(run: &str, label: &str) -> B256 {
    keccak256(format!("policy-engine/f020203/{run}/{label}"))
}

/// Costs for mode A only need plain transfers; no profile, no setup.
pub(crate) fn plain_costs() -> (Costs, Limits) {
    (
        Costs {
            plain_existing: 21_000,
            plain_new: 21_000,
            fixed: 0,
            per_existing: 0,
            per_new: 0,
            state_gas_new: 0,
            setup: 0,
        },
        Limits {
            regular: u64::MAX,
            total: u64::MAX,
            calldata: u64::MAX,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_ids_differ_per_run_and_label() {
        assert_ne!(chunk_id("R-1", "C1"), chunk_id("R-1", "C2"));
        assert_ne!(chunk_id("R-1", "C1"), chunk_id("R-2", "C1"));
        assert_eq!(chunk_id("R-1", "C1"), chunk_id("R-1", "C1"));
    }
}
