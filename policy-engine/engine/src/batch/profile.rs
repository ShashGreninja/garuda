//! f020202. Measured gas costs for one chain, which the planner prices every option with.
//!
//! Nothing here is hardcoded from a fork's spec: `calibrate` measures each number from real
//! receipts on an anvil fork of the target chain, because the rules move under us
//! (Sepolia runs Glamsterdam's EIP-8037 state-gas pricing; mainnet still runs Fusaka).

use serde::{Deserialize, Serialize};

/// EIP-7825 (Fusaka): no transaction may set a gas limit above 2^24.
pub const TX_GAS_CAP: u64 = 1 << 24;

/// Geth's default transaction-pool limit on a transaction's encoded size (4 x 32 KiB).
/// Larger transactions are dropped by most nodes before they reach a block.
pub const TXPOOL_MAX_TX_BYTES: u64 = 128 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GasProfile {
    pub chain_id: u64,
    /// Unix seconds when this was measured.
    pub measured_at: u64,
    /// Block the anvil fork was taken from (0 for a local chain).
    pub fork_block: u64,
    /// The chain's block gas limit when measured.
    pub block_gas_limit: u64,
    /// True when creating an account is charged as EIP-8037 state gas, which does not count
    /// against the per-transaction cap. Detected, not configured: a plain transfer to a new
    /// account costs more than one to an existing account only under EIP-8037.
    pub state_gas_metered: bool,

    /// A plain ETH transfer to an account that already exists.
    pub plain_existing: u64,
    /// A plain ETH transfer to an empty account (no balance, nonce or code).
    pub plain_new: u64,

    /// One contract per mandate (the non-batched contract baseline).
    pub recurring: RecurringCosts,
    /// A BatchPayer contract deployed by the payer.
    pub batch_payer: BatchCosts,
    /// The payer's account delegated to the shared BatchExecutor with EIP-7702.
    pub executor: BatchCosts,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecurringCosts {
    /// Deploying one RecurringPayment contract.
    pub deploy: u64,
    /// First `pay()`: also writes the zero `paid` slot to non-zero.
    pub first_pay: u64,
    /// Every later `pay()`.
    pub next_pay: u64,
}

/// Gas of one batch transaction paying k payees: `fixed + sum(per payee)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BatchCosts {
    /// One-time setup for this payer: deploying BatchPayer, or the EIP-7702 delegation.
    pub setup: u64,
    /// One-time cost of deploying the shared contract, paid only if nobody has yet
    /// (the BatchExecutor; zero for BatchPayer, whose deploy is `setup`).
    pub shared_deploy: u64,
    pub fixed: u64,
    pub per_existing: u64,
    /// Includes creating the account.
    pub per_new: u64,
}

impl GasProfile {
    /// Extra gas, beyond `plain_existing`, a plain transfer pays to create an account.
    /// Under EIP-8037 this is state gas.
    pub fn account_creation_state_gas(&self) -> u64 {
        if self.state_gas_metered {
            self.plain_new.saturating_sub(self.plain_existing)
        } else {
            0
        }
    }

    /// The part of a batched payment that counts toward the per-transaction cap.
    pub fn regular_part(&self, costs: &BatchCosts, new: bool) -> u64 {
        if new {
            costs
                .per_new
                .saturating_sub(self.account_creation_state_gas())
        } else {
            costs.per_existing
        }
    }

    pub fn plain(&self, new: bool) -> u64 {
        if new {
            self.plain_new
        } else {
            self.plain_existing
        }
    }

    /// What a contract's value call pays on top to create the payee's account.
    pub fn contract_new_account_surcharge(&self) -> u64 {
        self.batch_payer
            .per_new
            .saturating_sub(self.batch_payer.per_existing)
    }

    pub fn age_days(&self, now: u64) -> u64 {
        now.saturating_sub(self.measured_at) / 86_400
    }
}

/// Least-squares-free fit for a cost that is linear in k: two points give the line, a
/// third checks it. Returns `(fixed, per_payee)` or `None` if the middle point is off by
/// more than 1%, meaning the cost is not linear and the model must not be trusted.
pub fn fit_linear(points: &[(u64, u64)]) -> Option<(u64, u64)> {
    let (k0, g0) = *points.first()?;
    let (k1, g1) = *points.last()?;
    if k1 <= k0 || g1 < g0 {
        return None;
    }
    let per = (g1 - g0) / (k1 - k0);
    let fixed = g0.checked_sub(per * k0)?;
    for &(k, g) in points {
        let predicted = fixed + per * k;
        if predicted.abs_diff(g) * 100 > g {
            return None;
        }
    }
    Some((fixed, per))
}

/// The profiles measured when the engine was built, used until `calibrate` saves a fresher
/// one for the chain (daemon-recurring commit 2: the executor's run limits).
pub fn bundled(chain_id: u64) -> GasProfile {
    if chain_id == 11_155_111 {
        sepolia()
    } else {
        GasProfile {
            chain_id,
            ..osaka()
        }
    }
}

/// Receipts measured on anvil 1.9.0 with `--hardfork osaka` (mainnet rules since Fusaka),
/// 2026-11-08. Kept here so planner tests run without a chain.
pub fn osaka() -> GasProfile {
    GasProfile {
        chain_id: 31_337,
        measured_at: 0,
        fork_block: 0,
        block_gas_limit: 60_000_000,
        state_gas_metered: false,
        plain_existing: 21_000,
        plain_new: 21_000,
        recurring: RecurringCosts {
            deploy: 359_766,
            first_pay: 53_244,
            next_pay: 36_144,
        },
        batch_payer: BatchCosts {
            setup: 287_757,
            shared_deploy: 0,
            fixed: 22_369,
            per_existing: 10_150,
            per_new: 35_150,
        },
        executor: BatchCosts {
            setup: 36_844,
            shared_deploy: 256_288,
            fixed: 22_362,
            per_existing: 10_150,
            per_new: 35_150,
        },
    }
}

/// The same measurements on an anvil fork of Sepolia (Glamsterdam, EIP-8037), 2026-11-08.
/// Identical to `--hardfork amsterdam`.
pub fn sepolia() -> GasProfile {
    GasProfile {
        chain_id: 11_155_111,
        measured_at: 0,
        fork_block: 0,
        block_gas_limit: 199_804_689,
        state_gas_metered: true,
        plain_existing: 21_000,
        plain_new: 204_600,
        recurring: RecurringCosts {
            deploy: 2_399_246,
            first_pay: 143_964,
            next_pay: 46_044,
        },
        batch_payer: BatchCosts {
            setup: 1_898_917,
            shared_deploy: 0,
            fixed: 22_369,
            per_existing: 12_850,
            per_new: 196_450,
        },
        executor: BatchCosts {
            setup: 58_061,
            shared_deploy: 1_671_908,
            fixed: 16_362,
            per_existing: 12_850,
            per_new: 196_450,
        },
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    pub use super::{osaka, sepolia};

    #[test]
    fn linear_fit_matches_measurements_and_rejects_curves() {
        // BatchPayer on osaka: k = 1, 10, 100.
        let fit = fit_linear(&[(1, 32_519), (10, 123_881), (100, 1_037_381)]).unwrap();
        assert_eq!(fit.1, 10_150);
        assert!(fit.0.abs_diff(22_369) < 200);
        assert!(fit_linear(&[(1, 100), (10, 5_000), (20, 2_000)]).is_none());
        assert!(fit_linear(&[(1, 100), (2, 200), (3, 900)]).is_none());
        assert!(fit_linear(&[(5, 100)]).is_none());
    }

    #[test]
    fn state_gas_is_split_out_only_under_eip_8037() {
        let s = sepolia();
        assert_eq!(s.account_creation_state_gas(), 183_600);
        assert_eq!(s.regular_part(&s.batch_payer, true), 12_850);
        let o = osaka();
        assert_eq!(o.account_creation_state_gas(), 0);
        assert_eq!(o.regular_part(&o.batch_payer, true), 35_150);
    }
}
