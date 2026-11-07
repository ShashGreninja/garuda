//! f010201. Parses output.json: `{"payer": name, "payee": name | 0x-address, "amount": ETH string}`,
//! plus the name/address/ETH parsers every other input path (prompts, admin) reuses.

use std::path::Path;

use alloy_primitives::{Address, U256};
use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::types::{PayeeRef, Request};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    payer: String,
    payee: String,
    amount: String,
}

pub fn load(path: &Path) -> Result<Request> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    parse(&text).with_context(|| format!("invalid {}", path.display()))
}

pub fn parse(json: &str) -> Result<Request> {
    let raw: Raw = serde_json::from_str(json)?;
    Ok(Request {
        payer: name(&raw.payer).context("payer")?,
        payee: payee(&raw.payee).context("payee")?,
        amount_wei: eth(&raw.amount).context("amount")?,
    })
}

/// `0x...` is an address and must be valid; anything else is a name. Never falls back.
pub fn payee(s: &str) -> Result<PayeeRef> {
    let s = s.trim();
    if s.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("0x")) {
        Ok(PayeeRef::Address(address(s)?))
    } else {
        Ok(PayeeRef::Name(name(s)?))
    }
}

/// Trimmed, lowercased, ASCII `[a-z0-9 _-]`, 1..=32 chars.
pub fn name(s: &str) -> Result<String> {
    let n = s.trim().to_ascii_lowercase();
    if n.is_empty() || n.len() > 32 {
        bail!("name must be 1-32 characters");
    }
    if !n
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, ' ' | '_' | '-'))
    {
        bail!("name {s:?} may only use a-z, 0-9, space, _ and -");
    }
    Ok(n)
}

/// 0x + 40 hex. Mixed case must be a valid EIP-55 checksum; all-lowercase is accepted.
pub fn address(s: &str) -> Result<Address> {
    let s = s.trim();
    let hex = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or("");
    if hex.len() != 40 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("{s:?} is not a full address (0x followed by 40 hex characters)");
    }
    let lowered = format!("0x{}", hex.to_ascii_lowercase());
    if hex.chars().any(|c| c.is_ascii_uppercase()) {
        Address::parse_checksummed(format!("0x{hex}"), None)
            .map_err(|_| anyhow::anyhow!("{s:?} has an invalid checksum (mistyped?)"))
    } else {
        Ok(lowered.parse()?)
    }
}

const ETHER: u64 = 1_000_000_000_000_000_000;

/// Positive decimal ETH string -> wei. At most 18 decimals, no sign, no exponent.
pub fn eth(s: &str) -> Result<U256> {
    let s = s.trim();
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    let digits = |d: &str| d.chars().all(|c| c.is_ascii_digit());
    if (whole.is_empty() && frac.is_empty()) || !digits(whole) || !digits(frac) {
        bail!("{s:?} is not a plain ETH amount like 0.25");
    }
    if frac.len() > 18 {
        bail!("{s:?} has more than 18 decimals");
    }
    let whole = if whole.is_empty() {
        U256::ZERO
    } else {
        U256::from_str_radix(whole, 10)?
    };
    let frac = if frac.is_empty() {
        U256::ZERO
    } else {
        U256::from_str_radix(&format!("{frac:0<18}"), 10)?
    };
    let wei = whole
        .checked_mul(U256::from(ETHER))
        .and_then(|w| w.checked_add(frac))
        .ok_or_else(|| anyhow::anyhow!("{s:?} is too large"))?;
    if wei.is_zero() {
        bail!("amount must be more than 0");
    }
    Ok(wei)
}

/// wei -> "1.25" (no trailing zeros).
pub fn fmt_eth(wei: U256) -> String {
    fmt_units(wei, 18)
}

/// Exact fixed-point formatting of `wei` in units of 10^decimals (decimals <= 19).
pub fn fmt_units(wei: U256, decimals: usize) -> String {
    let (whole, frac) = wei.div_rem(U256::from(10u64).pow(U256::from(decimals)));
    let frac = format!("{:0decimals$}", frac.to::<u64>());
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{frac}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOWER: &str = "0x52908400098527886e0f7030069857d2e4169ee7";
    const CHECKSUMMED: &str = "0x52908400098527886E0F7030069857D2E4169EE7";

    #[test]
    fn contract() {
        let r = parse(r#"{"payer":" Savings ","payee":"alice","amount":"1.5"}"#).unwrap();
        assert_eq!(r.payer, "savings");
        assert_eq!(r.payee, PayeeRef::Name("alice".into()));
        assert_eq!(r.amount_wei, U256::from(15u64) * U256::from(ETHER / 10));
        let r = parse(&format!(
            r#"{{"payer":"s","payee":"{LOWER}","amount":"1"}}"#
        ))
        .unwrap();
        assert!(matches!(r.payee, PayeeRef::Address(_)));
        // old field names and extra fields are rejected
        assert!(parse(r#"{"payerAddress":"x","payee":"a","amount":"1"}"#).is_err());
        assert!(parse(r#"{"payer":"s","payee":"a","amount":"1","note":"x"}"#).is_err());
    }

    #[test]
    fn addresses() {
        assert!(address(LOWER).is_ok());
        assert!(address(CHECKSUMMED).is_ok());
        // one flipped case = bad checksum
        assert!(address("0x52908400098527886E0F7030069857D2E4169Ee7").is_err());
        // truncated or display-shortened addresses never become names
        assert!(payee("0x5290…9ee7").is_err());
        assert!(payee("0x52908400098527886e0f7030069857d2e4169e").is_err());
    }

    #[test]
    fn names() {
        assert!(name("alice.eth").is_err()); // ENS never reaches cast
        assert!(name("аlice").is_err()); // Cyrillic а
        assert!(name("").is_err());
        assert_eq!(name(" Bob_2 ").unwrap(), "bob_2");
    }

    #[test]
    fn amounts() {
        assert_eq!(eth("0.000000000000000001").unwrap(), U256::from(1u64));
        assert_eq!(eth(".5").unwrap(), U256::from(ETHER / 2));
        for bad in [
            "0",
            "0.0",
            "-1",
            "1e18",
            "1.0000000000000000001",
            "",
            ".",
            "1,5",
        ] {
            assert!(eth(bad).is_err(), "{bad} should be rejected");
        }
        assert_eq!(fmt_eth(eth("1.25").unwrap()), "1.25");
        assert_eq!(fmt_eth(eth("3").unwrap()), "3");
    }
}
