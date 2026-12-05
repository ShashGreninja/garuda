//! development. Cap breach reporting and conservative wei -> gwei rounding for Cedar.
//!
//! Cedar's Long is i64 (overflows at ~9.22 ETH in wei), so Cedar compares gwei.
//! Amounts round UP and caps round DOWN, so rounding can only ever deny, never allow.

use alloy_primitives::U256;
use anyhow::{Result, bail};

use crate::types::{Asset, CapBreach, CapKind, ResolvedTx};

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
    // The wallet's own limits (D205).
    let p = &tx.policy;
    if let Some(cap) = p.wallet_tx_cap_wei.filter(|cap| tx.amount_wei > *cap) {
        out.push(CapBreach {
            kind: CapKind::WalletPerTx,
            cap_wei: cap,
            attempted_wei: tx.amount_wei,
        });
    }
    let week = p.wallet_week_total_wei.max(tx.amount_wei);
    if let Some(cap) = p.wallet_weekly_cap_wei.filter(|cap| week > *cap) {
        out.push(CapBreach {
            kind: CapKind::WalletWeekly,
            cap_wei: cap,
            attempted_wei: week,
        });
    }
    out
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

/// An amount in the Cedar unit of `asset` (D187): gwei for ETH (rounded up), the token's
/// smallest unit for a token (exact). Too big for i64 is an error.
pub fn cedar_amount(asset: Asset, units: U256) -> Result<i64> {
    match asset {
        Asset::Eth => amount_gwei(units),
        Asset::Token(_) => {
            if units > U256::from(i64::MAX as u64) {
                bail!("amount is too large to evaluate");
            }
            Ok(units.to::<u64>() as i64)
        }
    }
}

/// A cap in the Cedar unit of `asset`: gwei rounded down for ETH, exact for a token;
/// clamped to i64::MAX (clamping a cap down is still safe).
pub fn cedar_cap(asset: Asset, units: U256) -> i64 {
    match asset {
        Asset::Eth => cap_gwei(units),
        Asset::Token(_) => units.min(U256::from(i64::MAX as u64)).to::<u64>() as i64,
    }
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
}
