//! f010201. Cap breach reporting and conservative wei -> gwei rounding for Cedar.
//!
//! Cedar's Long is i64 (overflows at ~9.22 ETH in wei), so Cedar compares gwei.
//! Amounts round UP and caps round DOWN, so rounding can only ever deny, never allow.
//! A token's amounts reach Cedar in its own units scaled to at most 9 decimals (D136): a
//! 6-decimal token like USDT goes in exactly, as atomic units.

use alloy_primitives::U256;
use anyhow::{Result, bail};

use crate::types::{CapBreach, CapKind, ResolvedTx};

const GWEI: u64 = 1_000_000_000;

/// Exact (wei) comparison: what the user is told, and what the password overrides.
pub fn breaches(tx: &ResolvedTx) -> Vec<CapBreach> {
    let mut out = Vec::new();
    if let Some(cap) = tx.tx_cap_wei.filter(|cap| tx.amount_wei > *cap) {
        out.push(CapBreach {
            kind: CapKind::PerTx,
            cap_wei: cap,
            attempted_wei: tx.amount_wei,
        });
    }
    if let Some(cap) = tx.weekly_cap_wei.filter(|cap| tx.week_total_wei > *cap) {
        out.push(CapBreach {
            kind: CapKind::Weekly,
            cap_wei: cap,
            attempted_wei: tx.week_total_wei,
        });
    }
    out
}

/// What one Cedar unit is worth in an asset's atomic units: 1 gwei for ETH (18 decimals),
/// 1 for a token with 9 decimals or fewer.
fn cedar_unit(decimals: u8) -> U256 {
    U256::from(10u64).pow(U256::from(decimals.saturating_sub(9)))
}

/// `amount_gwei` for an asset with `decimals` (ETH: 18).
pub fn amount_units(atomic: U256, decimals: u8) -> Result<i64> {
    let (q, r) = atomic.div_rem(cedar_unit(decimals));
    let q = if r.is_zero() { q } else { q + U256::from(1u64) };
    if q > U256::from(i64::MAX as u64) {
        bail!("amount is too large to evaluate");
    }
    Ok(q.to::<u64>() as i64)
}

/// `cap_gwei` for an asset with `decimals` (ETH: 18).
pub fn cap_units(atomic: U256, decimals: u8) -> i64 {
    let q = atomic / cedar_unit(decimals);
    if q > U256::from(i64::MAX as u64) {
        i64::MAX
    } else {
        q.to::<u64>() as i64
    }
}

/// Amount side: ceil(wei / 1 gwei). Too big for i64 is an error (the run stops).
pub fn amount_gwei(wei: U256) -> Result<i64> {
    let (q, r) = wei.div_rem(U256::from(GWEI));
    let q = if r.is_zero() { q } else { q + U256::from(1u64) };
    if q > U256::from(i64::MAX as u64) {
        bail!("amount is too large to evaluate");
    }
    Ok(q.to::<u64>() as i64)
}

/// Cap side: floor(wei / 1 gwei), clamped to i64::MAX (clamping a cap down is still safe).
pub fn cap_gwei(wei: U256) -> i64 {
    let q = wei / U256::from(GWEI);
    if q > U256::from(i64::MAX as u64) {
        i64::MAX
    } else {
        q.to::<u64>() as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_never_lets_one_wei_over_through() {
        let cap = U256::from(5 * GWEI);
        let over = cap + U256::from(1u64);
        assert!(amount_gwei(over).unwrap() > cap_gwei(cap));
        // a sub-gwei cap rounds to 0, so any amount is over it
        assert_eq!(cap_gwei(U256::from(GWEI - 1)), 0);
        assert_eq!(amount_gwei(U256::from(1u64)).unwrap(), 1);
        assert_eq!(amount_gwei(cap).unwrap(), cap_gwei(cap));
        assert!(amount_gwei(U256::MAX).is_err());
        assert_eq!(cap_gwei(U256::MAX), i64::MAX);
    }

    #[test]
    fn units_match_gwei_for_eth_and_are_exact_for_usdt() {
        for v in [1u64, GWEI - 1, GWEI, 5 * GWEI + 1] {
            let v = U256::from(v);
            assert_eq!(amount_units(v, 18).unwrap(), amount_gwei(v).unwrap());
            assert_eq!(cap_units(v, 18), cap_gwei(v));
        }
        // 20 USDT against a 25 USDT cap: exact, no rounding at all.
        assert_eq!(
            amount_units(U256::from(20_000_000u64), 6).unwrap(),
            20_000_000
        );
        assert_eq!(cap_units(U256::from(25_000_000u64), 6), 25_000_000);
        // One atomic unit over is over.
        assert!(
            amount_units(U256::from(25_000_001u64), 6).unwrap()
                > cap_units(U256::from(25_000_000u64), 6)
        );
    }
}
