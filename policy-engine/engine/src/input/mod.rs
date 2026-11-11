//! Parses a pipeline output (`docs/PIPELINE-OUTPUT.md`). The required `intent` field picks
//! the strict per-intent parser; the name/address/ETH parsers below are shared by every
//! intent and by the other input paths (prompts, admin).

mod config;
mod pay;
mod recurring;

use std::path::Path;

use alloy_primitives::{Address, U256};
use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::types::{PayeeRef, Payment, Request};

/// Most payees one file may name (PIPELINE-OUTPUT 2.4 rule 5).
/// 100 since D50 (was 10, D30): 100 payees fit one batch transaction on osaka and on Sepolia.
pub const MAX_PAYEES: usize = 100;

/// Step one of the two-step parse: only the tag. Other fields are ignored here and checked
/// by the intent's own `deny_unknown_fields` struct.
#[derive(Deserialize)]
struct Envelope {
    intent: String,
}

pub fn load(path: &Path) -> Result<Request> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    parse(&text).with_context(|| format!("invalid {}", path.display()))
}

pub fn parse(json: &str) -> Result<Request> {
    let env: Envelope = serde_json::from_str(json).context("missing or invalid intent")?;
    match env.intent.as_str() {
        "pay" => Ok(Request::Pay(pay::parse(json)?)),
        "recurring" => Ok(Request::Recurring(recurring::parse(json)?)),
        "config" => Ok(Request::Config(config::parse(json)?)),
        other => bail!("unknown intent {other:?}"),
    }
}

/// Every list must have as many entries as `payees` (checked before any element is parsed),
/// between 1 and `MAX_PAYEES`. Returns the parsed payee/amount pairs, with no payee repeated.
fn payments(
    payees: &[String],
    amounts: &[String],
    others: &[(&str, usize)],
) -> Result<Vec<Payment>> {
    let n = payees.len();
    if n == 0 {
        bail!("payees is empty");
    }
    if n > MAX_PAYEES {
        bail!("payees has {n} entries; at most {MAX_PAYEES} are allowed");
    }
    for (field, len) in [("amounts", amounts.len())].iter().chain(others) {
        if *len != n {
            bail!("payees has {n} entries but {field} has {len}");
        }
    }
    let mut out: Vec<Payment> = Vec::with_capacity(n);
    for (i, (p, a)) in payees.iter().zip(amounts).enumerate() {
        let payee = payee(p).with_context(|| format!("payees[{i}]"))?;
        if let Some(j) = out.iter().position(|q| q.payee == payee) {
            bail!("payees[{i}] repeats payees[{j}]: a payee may appear only once");
        }
        let amount_wei = eth(a).with_context(|| format!("amounts[{i}]"))?;
        out.push(Payment { payee, amount_wei });
    }
    Ok(out)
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

/// A keystore account is passed to `cast --account`: keep it a plain file name.
pub fn account(s: &str) -> Result<()> {
    if s.is_empty()
        || !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        || s.starts_with('.')
    {
        bail!("keystore account must be a plain name like `savings` (a-z, 0-9, . _ -)");
    }
    Ok(())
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

    fn examples(dir: &str) -> Vec<(std::path::PathBuf, String)> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../pipeline-outputs")
            .join(dir);
        let mut out: Vec<_> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()))
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .map(|p| (p.clone(), std::fs::read_to_string(&p).unwrap()))
            .collect();
        out.sort();
        assert!(!out.is_empty(), "no examples in {}", dir.display());
        out
    }

    #[test]
    fn shared_examples() {
        for (path, json) in examples("valid") {
            if let Err(e) = parse(&json) {
                panic!("{} must parse: {e:#}", path.display());
            }
        }
        for (path, json) in examples("invalid") {
            assert!(parse(&json).is_err(), "{} must be rejected", path.display());
        }
    }

    #[test]
    fn pay() {
        let r = parse(&format!(
            r#"{{"intent":"pay","payer":" Savings ","payees":["alice","{LOWER}"],"amounts":["1.5","2"]}}"#
        ))
        .unwrap();
        let Request::Pay(r) = r else {
            panic!("not pay")
        };
        assert_eq!(r.payer, "savings");
        assert_eq!(r.payments[0].payee, PayeeRef::Name("alice".into()));
        assert_eq!(
            r.payments[0].amount_wei,
            U256::from(15u64) * U256::from(ETHER / 10)
        );
        assert!(matches!(r.payments[1].payee, PayeeRef::Address(_)));
    }

    #[test]
    fn intent_is_required_and_closed() {
        let rejected = |json: &str, why: &str| {
            let err = format!("{:#}", parse(json).unwrap_err());
            assert!(err.contains(why), "{json}: {err}");
        };
        // the old single-payee shape and old field names
        rejected(r#"{"payer":"s","payee":"a","amount":"1"}"#, "intent");
        rejected(
            r#"{"intent":"Pay","payer":"s","payees":["a"],"amounts":["1"]}"#,
            "unknown intent",
        );
        rejected(
            r#"{"intent":"send","payer":"s","payees":["a"],"amounts":["1"]}"#,
            "unknown intent",
        );
        rejected(
            r#"{"intent":1,"payer":"s","payees":["a"],"amounts":["1"]}"#,
            "intent",
        );
        // tag and fields must agree; extra fields are rejected
        rejected(
            r#"{"intent":"pay","payer":"s","payees":["a"],"amounts":["1"],"every":["week"]}"#,
            "unknown field",
        );
        rejected(
            r#"{"intent":"pay","payer":"s","payees":["a"],"amounts":["1"],"note":"x"}"#,
            "unknown field",
        );
        rejected(
            r#"{"intent":"recurring","payer":"s","payees":["a"],"amounts":["1"]}"#,
            "missing field",
        );
        // a second document after the first
        rejected(
            r#"{"intent":"pay","payer":"s","payees":["a"],"amounts":["1"]} {}"#,
            "trailing",
        );
    }

    #[test]
    fn lists() {
        let pay = |payees: &str, amounts: &str| {
            parse(&format!(
                r#"{{"intent":"pay","payer":"s","payees":{payees},"amounts":{amounts}}}"#
            ))
            .map_err(|e| format!("{e:#}"))
        };
        assert!(pay("[]", "[]").unwrap_err().contains("empty"));
        assert!(
            pay(r#"["a","b"]"#, r#"["1"]"#)
                .unwrap_err()
                .contains("amounts has 1")
        );
        let many = format!(
            "[{}]",
            (0..=MAX_PAYEES)
                .map(|i| format!("\"p{i}\""))
                .collect::<Vec<_>>()
                .join(",")
        );
        let ones = format!("[{}]", ["\"1\""; MAX_PAYEES + 1].join(","));
        assert!(pay(&many, &ones).unwrap_err().contains("at most"));
        // the error names the field and index
        assert!(
            pay(r#"["a","b"]"#, r#"["1","1.0000000000000000001"]"#)
                .unwrap_err()
                .contains("amounts[1]")
        );
        assert!(
            pay(r#"["a","0x12"]"#, r#"["1","1"]"#)
                .unwrap_err()
                .contains("payees[1]")
        );
        // numbers are never amounts
        assert!(pay(r#"["a"]"#, "[1]").is_err());
        // duplicates compare after trimming/lowercasing, and by address
        assert!(
            pay(r#"["alice"," Alice"]"#, r#"["1","1"]"#)
                .unwrap_err()
                .contains("only once")
        );
        assert!(
            pay(&format!(r#"["{LOWER}","{CHECKSUMMED}"]"#), r#"["1","1"]"#)
                .unwrap_err()
                .contains("only once")
        );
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
