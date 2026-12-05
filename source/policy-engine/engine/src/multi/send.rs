//! development. When a pending transaction counts as stuck, and the fees a replacement (speed up
//! or cancel) signs with. The daemon's watchdog (`daemon/watch.rs`) uses these.

use alloy_primitives::U256;

/// Blocks a transaction may wait before it counts as stuck (about 36 s on Sepolia).
pub const STUCK_BLOCKS: u64 = 3;
/// A replacement raises both fees by 12.5%. geth refuses one that doesn't raise both the
/// max fee and the priority fee by at least 10% ("replacement transaction underpriced"),
/// and other clients have similar rules; the extra 2.5% is margin for rounding.
pub const BUMP_NUM: u64 = 9;
pub const BUMP_DEN: u64 = 8;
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
