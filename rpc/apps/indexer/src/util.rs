//! Hex parsing / formatting helpers.

use std::time::{SystemTime, UNIX_EPOCH};

use alloy_primitives::{hex, Address, U256};
use anyhow::{anyhow, bail};
use serde_json::Value;

pub type Addr = [u8; 20];
pub type H256 = [u8; 32];

pub const ZERO_ADDR: Addr = [0u8; 20];

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn unhex(s: &str) -> anyhow::Result<Vec<u8>> {
    let h = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    if h.len() % 2 == 1 {
        let padded = format!("0{h}");
        return hex::decode(&padded).map_err(|e| anyhow!("bad hex {s}: {e}"));
    }
    hex::decode(h).map_err(|e| anyhow!("bad hex {s}: {e}"))
}

fn as_str(v: &Value) -> anyhow::Result<&str> {
    v.as_str().ok_or_else(|| anyhow!("expected hex string, got {v}"))
}

pub fn hex_u64(v: &Value) -> anyhow::Result<u64> {
    let s = as_str(v)?;
    Ok(u64::from_str_radix(s.trim_start_matches("0x"), 16)?)
}

pub fn hex_u128(v: &Value) -> anyhow::Result<u128> {
    let s = as_str(v)?;
    Ok(u128::from_str_radix(s.trim_start_matches("0x"), 16)?)
}

pub fn hex_u256(v: &Value) -> anyhow::Result<U256> {
    let s = as_str(v)?;
    let h = s.trim_start_matches("0x");
    if h.is_empty() {
        return Ok(U256::ZERO);
    }
    U256::from_str_radix(h, 16).map_err(|e| anyhow!("bad uint256 {s}: {e}"))
}

pub fn bytes_to_addr(b: &[u8]) -> anyhow::Result<Addr> {
    b.try_into().map_err(|_| anyhow!("address must be 20 bytes, got {}", b.len()))
}

pub fn hex_addr(v: &Value) -> anyhow::Result<Addr> {
    bytes_to_addr(&unhex(as_str(v)?)?)
}

pub fn hex_h256(v: &Value) -> anyhow::Result<H256> {
    let b = unhex(as_str(v)?)?;
    b.as_slice().try_into().map_err(|_| anyhow!("hash must be 32 bytes, got {}", b.len()))
}

/// A 32-byte log topic holding an address (last 20 bytes).
pub fn topic_addr(v: &Value) -> anyhow::Result<Addr> {
    let h = hex_h256(v)?;
    let mut a = [0u8; 20];
    a.copy_from_slice(&h[12..]);
    Ok(a)
}

pub fn parse_addr(s: &str) -> anyhow::Result<Addr> {
    bytes_to_addr(&unhex(s)?)
}

pub fn parse_h256(s: &str) -> anyhow::Result<H256> {
    let b = unhex(s)?;
    b.as_slice().try_into().map_err(|_| anyhow!("hash must be 32 bytes, got {}", b.len()))
}

/// Decimal, or 0x-prefixed hex.
pub fn parse_u256(s: &str) -> anyhow::Result<U256> {
    let r = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => U256::from_str_radix(h, 16),
        None => {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                bail!("bad uint256 {s}");
            }
            U256::from_str_radix(s, 10)
        }
    };
    r.map_err(|e| anyhow!("bad uint256 {s}: {e}"))
}

pub fn hex_str(b: &[u8]) -> String {
    format!("0x{}", hex::encode(b))
}

pub fn addr_str(b: &[u8]) -> String {
    if b.len() == 20 {
        Address::from_slice(b).to_checksum(None)
    } else {
        hex_str(b)
    }
}

pub fn day_of(ts: i64) -> i64 {
    ts.div_euclid(86_400)
}

/// `2026-11-14` for a unix day number (UTC, proleptic Gregorian).
pub fn day_str(day: i64) -> String {
    // civil_from_days, Howard Hinnant's algorithm
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_strings() {
        assert_eq!(day_str(0), "1970-01-01");
        assert_eq!(day_str(day_of(1_763_078_400)), "2025-11-14");
        assert_eq!(day_str(day_of(951_782_400)), "2000-02-29");
    }

    #[test]
    fn parsing() {
        assert_eq!(parse_u256("1000").unwrap(), U256::from(1000u64));
        assert_eq!(parse_u256("0x10").unwrap(), U256::from(16u64));
        assert!(parse_u256("-1").is_err());
        assert!(parse_addr("0x1234").is_err());
        assert_eq!(hex_u64(&Value::from("0x0")).unwrap(), 0);
        assert_eq!(unhex("0x1").unwrap(), vec![1]);
    }
}
