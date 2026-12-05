//! Parses a pipeline output (`reference/PIPELINE-OUTPUT.md`). The required `intent` field picks
//! the strict per-intent parser; the name/address/ETH parsers below are shared by every
//! intent and by the other input paths (prompts, the CLI).

mod declared;
mod directory;
mod pay;
mod read;
/// The most rows one `activity` answers; the daemon clamps to it too.
pub use read::MAX_ACTIVITY;
mod recurring;
mod request;

pub use recurring::MAX_ALIGN_DAYS;

use alloy_primitives::{Address, U256};
use anyhow::{Context, Result, bail};

use crate::types::{Asset, Parsed, PayeeRef, Payment, Request};

/// Most payees one file may name (PIPELINE-OUTPUT 2.4 rule 5).
/// 100 since D50 (was 10, D30): 100 payees fit one batch transaction on osaka and on Sepolia.
pub const MAX_PAYEES: usize = 100;

/// The request alone, for paths that keep no request record (the legacy CLI, tests).
pub fn parse(json: &str) -> Result<Request> {
    parse_full(json).map(|p| p.request)
}

/// Most `meta` entries one request may carry (PIPELINE-OUTPUT section 9).
pub const MAX_META: usize = 32;
/// Longest `meta` string value, in bytes (room for a prompt or a P-LLM program).
pub const MAX_META_TEXT: usize = 8 * 1024;
/// Most bytes all of `meta` may hold, as written.
pub const MAX_META_TOTAL: usize = 32 * 1024;
/// Longest list in a `meta` value.
pub const MAX_META_LIST: usize = 16;

/// The envelope (`intent`, `requested_at`, `meta`), then the intent's strict parse on what
/// is left. `meta` is checked for shape only: the engine stores it and never acts on it.
pub fn parse_full(json: &str) -> Result<Parsed> {
    let mut v: serde_json::Value =
        serde_json::from_str(json).context("not a single JSON object")?;
    let obj = v
        .as_object_mut()
        .context("the request must be one JSON object")?;
    let intent = match obj.get("intent") {
        Some(serde_json::Value::String(s)) => s.clone(),
        _ => bail!("missing or invalid intent"),
    };
    let requested_at = match obj.remove("requested_at") {
        Some(t) => t
            .as_u64()
            .context("requested_at must be whole unix seconds (a JSON integer)")?,
        None => bail!("missing field `requested_at` (unix seconds the user sent the prompt)"),
    };
    let meta = match obj.remove("meta") {
        Some(m) => meta(&m).context("meta")?,
        None => Vec::new(),
    };
    let rest = v.to_string();
    let request = match intent.as_str() {
        "pay" => pay::parse(&rest)?,
        "recurring" => recurring::parse(&rest)?,
        // `config` was renamed `directory` with no alias (D135): it is an unknown intent.
        "directory" => directory::parse(&rest)?,
        "request" => request::parse(&rest)?,
        "swap" | "mandate" | "deposit" | "tx_control" | "network" | "wallet" | "settings"
        | "preferences" => Request::Declared(declared::parse(&intent, &rest)?),
        "status" | "history" | "insight" | "rate" | "activity" => read::parse(&intent, &rest)?,
        other => bail!("unknown intent {other:?}"),
    };
    Ok(Parsed {
        request,
        requested_at,
        meta,
    })
}

/// `{"<100-999>": scalar or list of scalars}` -> `(id, text)`. Strings are kept as written,
/// anything else as its JSON, so plain SQL can read every value.
fn meta(v: &serde_json::Value) -> Result<Vec<(u16, String)>> {
    use serde_json::Value;
    let obj = v.as_object().context("must be an object of id: value")?;
    if obj.len() > MAX_META {
        bail!("has {} entries; at most {MAX_META}", obj.len());
    }
    let scalar = |x: &Value| matches!(x, Value::String(_) | Value::Number(_) | Value::Bool(_));
    let mut out = Vec::with_capacity(obj.len());
    let mut total = 0;
    for (k, val) in obj {
        let id: u16 = match (k.len(), k.parse::<u16>()) {
            (3, Ok(n)) if (100..=999).contains(&n) => n,
            _ => bail!("{k:?} is not an id from \"100\" to \"999\""),
        };
        let text = match val {
            Value::String(s) => s.clone(),
            Value::Array(a) if a.len() <= MAX_META_LIST && a.iter().all(scalar) => val.to_string(),
            x if scalar(x) => x.to_string(),
            _ => bail!(
                "\"{k}\": a value is a string, number, bool or a list of up to {MAX_META_LIST} of those"
            ),
        };
        if text.len() > MAX_META_TEXT {
            bail!("\"{k}\" is over {MAX_META_TEXT} bytes");
        }
        total += text.len();
        out.push((id, text));
    }
    if total > MAX_META_TOTAL {
        bail!("is over {MAX_META_TOTAL} bytes in all");
    }
    Ok(out)
}

/// An asset symbol (`ETH`, `USDC`): 1-11 ASCII letters or digits, returned uppercase. Which
/// assets exist is the engine's pinned list per network, checked when the intent runs.
pub fn asset(s: &str) -> Result<String> {
    let a = s.trim().to_ascii_uppercase();
    if a.is_empty() || a.len() > 11 || !a.chars().all(|c| c.is_ascii_alphanumeric()) {
        bail!("{s:?} is not an asset symbol like ETH or USDC");
    }
    Ok(a)
}

/// A positive decimal amount (at most 18 decimals), kept as written for an asset whose
/// decimals aren't known yet.
pub fn decimal(s: &str) -> Result<String> {
    eth(s)?;
    Ok(s.trim().to_string())
}

/// Every list must have as many entries as `payees` (checked before any element is parsed),
/// between 1 and `MAX_PAYEES`. Returns the parsed payee/amount pairs, with no payee repeated.
fn payments(
    payees: &[String],
    amounts: &[String],
    assets: &[Asset],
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
        let asset = assets.get(i).copied().unwrap_or_default();
        let amount_wei = units(a, asset.decimals()).with_context(|| format!("amounts[{i}]"))?;
        out.push(Payment {
            payee,
            amount_wei,
            asset,
        });
    }
    Ok(out)
}

/// `tags[i]`: a tag name or null, each checked by the name rules.
fn tags(raw: &[Option<String>]) -> Result<Vec<Option<String>>> {
    raw.iter()
        .enumerate()
        .map(|(i, t)| {
            t.as_deref()
                .map(name)
                .transpose()
                .with_context(|| format!("tags[{i}]"))
        })
        .collect()
}

/// The first asset that isn't ETH, if any (recurring pays ETH only).
fn non_eth(raw: &[String]) -> Result<Option<String>> {
    for (i, a) in raw.iter().enumerate() {
        let a = asset(a).with_context(|| format!("assets[{i}]"))?;
        if a != "ETH" {
            return Ok(Some(a));
        }
    }
    Ok(None)
}

/// Each `assets[i]` as an `Asset` (D187), or `Err(symbol)` for the first one the engine
/// doesn't know (answered `unsupported`). Shapes are checked first.
fn known_assets(raw: &[String]) -> Result<std::result::Result<Vec<Asset>, String>> {
    let mut out = Vec::with_capacity(raw.len());
    for (i, a) in raw.iter().enumerate() {
        let a = asset(a).with_context(|| format!("assets[{i}]"))?;
        match Asset::parse(&a) {
            Some(x) => out.push(x),
            None => return Ok(Err(a)),
        }
    }
    Ok(Ok(out))
}

/// `0x...` is an address and must be valid; anything else is a name. Never falls back.
pub fn payee(s: &str) -> Result<PayeeRef> {
    let s = s.trim();
    if s.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("0x")) {
        Ok(PayeeRef::Address(address(s)?))
    } else if s.contains('.') {
        // A name can't hold a dot, so a dot means ENS (D106).
        Ok(PayeeRef::Ens(crate::ens::name(s)?))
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

/// Positive decimal ETH string -> wei. At most 18 decimals, no sign, no exponent.
pub fn eth(s: &str) -> Result<U256> {
    units(s, 18)
}

/// Positive decimal string -> the smallest unit of an asset with `decimals` places (D187):
/// `units("1.5", 6)` is 1,500,000. No sign, no exponent, at most `decimals` places.
pub fn units(s: &str, decimals: u8) -> Result<U256> {
    let s = s.trim();
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    let digits = |d: &str| d.chars().all(|c| c.is_ascii_digit());
    if (whole.is_empty() && frac.is_empty()) || !digits(whole) || !digits(frac) {
        let what = if decimals == 18 {
            "ETH amount"
        } else {
            "amount"
        };
        bail!("{s:?} is not a plain {what} like 0.25");
    }
    let places = usize::from(decimals);
    if frac.len() > places {
        bail!("{s:?} has more than {places} decimals");
    }
    let whole = if whole.is_empty() {
        U256::ZERO
    } else {
        U256::from_str_radix(whole, 10)?
    };
    let frac = if frac.is_empty() {
        U256::ZERO
    } else {
        U256::from_str_radix(&format!("{frac:0<places$}"), 10)?
    };
    let wei = whole
        .checked_mul(U256::from(10u64).pow(U256::from(decimals)))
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

/// wei -> gwei, exact ("1.5" for 1.5 gwei).
pub fn fmt_gwei(wei: U256) -> String {
    fmt_units(wei, 9)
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
    const ETHER: u64 = 1_000_000_000_000_000_000;

    use super::*;

    const LOWER: &str = "0x52908400098527886e0f7030069857d2e4169ee7";
    const CHECKSUMMED: &str = "0x52908400098527886E0F7030069857D2E4169EE7";

    fn examples(dir: &str) -> Vec<(std::path::PathBuf, String)> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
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
        // Each invalid example must fail for the reason its name gives.
        let why = |name: &str| match name {
            "meta-id-out-of-range.json" => "is not an id",
            "meta-object-value.json" => "a value is a string",
            "swap-bad-exact.json" => "exact",
            "status-unknown-section.json" => "is not one of",
            "activity-bad-direction.json" => "direction",
            "mandate-revoke-with-ids.json" => "leave out mandates",
            "pay-assets-length.json" => "assets",
            "pay-tags-length.json" => "tags",
            "wallet-with-keystore-path.json" => "unknown field `keystore`",
            "pay-ens-not-eth.json" => "only .eth",
            "directory-payee-address-and-ens.json" => "exactly one",
            "directory-unknown-change.json" => "unknown variant",
            "config-retired.json" => "unknown intent",
            "settings-with-password.json" => "unknown field `password`",
            "preferences-empty.json" => "at least one",
            "tx_control-clear-pending-with-target.json" => "no target",
            "request-bad-amount.json" => "18 decimals",
            "pay-usdt-decimals.json" => "more than 6 decimals",
            "request-unknown-field.json" => "unknown field",
            "request-missing-wallet.json" => "missing field",
            _ => "",
        };
        for (path, json) in examples("invalid") {
            let e = match parse(&json) {
                Ok(_) => panic!("{} must be rejected", path.display()),
                Err(e) => format!("{e:#}"),
            };
            let want = why(path.file_name().unwrap().to_str().unwrap());
            assert!(e.contains(want), "{}: {e}", path.display());
        }
    }

    #[test]
    fn meta_limits() {
        let pay = |meta: &str| {
            parse_full(&format!(
                r#"{{"intent":"pay","requested_at":5,"payer":"savings","payees":["alice"],"amounts":["1"],"meta":{meta}}}"#
            ))
        };
        let p = pay(r#"{"105":"pay alice","201":1,"999":[true,"x"]}"#).unwrap();
        assert_eq!(p.requested_at, 5);
        assert!(p.meta.contains(&(105, "pay alice".into())));
        assert!(p.meta.contains(&(201, "1".into())));
        assert!(p.meta.contains(&(999, r#"[true,"x"]"#.into())));
        for bad in [
            r#"{"099":"x"}"#,
            r#"{"1000":"x"}"#,
            r#"{"100":null}"#,
            r#"{"100":{"a":1}}"#,
            r#"{"100":[[1]]}"#,
            "[]",
        ] {
            assert!(pay(bad).is_err(), "{bad}");
        }
        let big = format!(r#"{{"100":"{}"}}"#, "x".repeat(MAX_META_TEXT + 1));
        assert!(pay(&big).is_err());
        let many: Vec<String> = (100..100 + MAX_META + 1)
            .map(|i| format!(r#""{i}":1"#))
            .collect();
        assert!(pay(&format!("{{{}}}", many.join(","))).is_err());
        let total: Vec<String> = (100..105)
            .map(|i| format!(r#""{i}":"{}""#, "x".repeat(MAX_META_TEXT)))
            .collect();
        assert!(pay(&format!("{{{}}}", total.join(","))).is_err());
        assert!(
            parse(r#"{"intent":"pay","payer":"savings","payees":["alice"],"amounts":["1"]}"#)
                .is_err(),
            "requested_at is required"
        );
    }

    #[test]
    fn pay() {
        let r = parse(&format!(
            r#"{{"intent":"pay","requested_at":1,"payer":" Savings ","payees":["alice","{LOWER}"],"amounts":["1.5","2"]}}"#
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
            r#"{"intent":"Pay","requested_at":1,"payer":"s","payees":["a"],"amounts":["1"]}"#,
            "unknown intent",
        );
        rejected(
            r#"{"intent":"send","requested_at":1,"payer":"s","payees":["a"],"amounts":["1"]}"#,
            "unknown intent",
        );
        rejected(
            r#"{"intent":1,"payer":"s","payees":["a"],"amounts":["1"]}"#,
            "intent",
        );
        // tag and fields must agree; extra fields are rejected
        rejected(
            r#"{"intent":"pay","requested_at":1,"payer":"s","payees":["a"],"amounts":["1"],"every":["week"]}"#,
            "unknown field",
        );
        rejected(
            r#"{"intent":"pay","requested_at":1,"payer":"s","payees":["a"],"amounts":["1"],"note":"x"}"#,
            "unknown field",
        );
        rejected(
            r#"{"intent":"recurring","requested_at":1,"payer":"s","payees":["a"],"amounts":["1"]}"#,
            "missing field",
        );
        // a second document after the first
        rejected(
            r#"{"intent":"pay","requested_at":1,"payer":"s","payees":["a"],"amounts":["1"]} {}"#,
            "trailing",
        );
    }

    #[test]
    fn lists() {
        let pay = |payees: &str, amounts: &str| {
            parse(&format!(
                r#"{{"intent":"pay","requested_at":1,"payer":"s","payees":{payees},"amounts":{amounts}}}"#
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
    fn ens_names_are_their_own_kind_of_payee() {
        assert_eq!(
            payee("Alice.eth").unwrap(),
            PayeeRef::Ens("alice.eth".into())
        );
        assert_eq!(payee("alice").unwrap(), PayeeRef::Name("alice".into()));
        // A dot is never a name: anything but plain ASCII .eth is refused, not looked up.
        for bad in ["alice.xyz", "alice.", "аlice.eth", "a b.eth"] {
            assert!(payee(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn names() {
        assert!(name("alice.eth").is_err()); // a payee name never holds an ENS name
        assert!(name("аlice").is_err()); // Cyrillic а
        assert!(name("").is_err());
        assert_eq!(name(" Bob_2 ").unwrap(), "bob_2");
    }

    /// D187: amounts take the asset's decimals; USDC has 6.
    #[test]
    fn usdc_amounts_use_six_decimals() {
        assert_eq!(units("1.5", 6).unwrap(), U256::from(1_500_000u64));
        assert_eq!(units("0.000001", 6).unwrap(), U256::from(1u64));
        let e = units("0.0000001", 6).unwrap_err().to_string();
        assert!(e.contains("more than 6 decimals"), "{e}");
        let pay = |assets: &str| {
            parse(&format!(
                r#"{{"intent":"pay","requested_at":1,"payer":"savings","payees":["alice","bob"],"amounts":["10","0.5"],"assets":{assets}}}"#
            ))
        };
        let Ok(Request::Pay(p)) = pay(r#"["usdc","ETH"]"#) else {
            panic!("a USDC and ETH pay parses");
        };
        assert_eq!(p.payments[0].asset, Asset::Token(&crate::types::USDC));
        assert_eq!(p.payments[0].amount_wei, U256::from(10_000_000u64));
        assert_eq!(p.payments[1].asset, Asset::Eth);
        assert_eq!(p.payments[1].amount_wei, U256::from(ETHER / 2));
        // A symbol the engine doesn't pay is still `unsupported`.
        assert!(matches!(
            pay(r#"["DAI","ETH"]"#).unwrap(),
            Request::Declared(crate::types::Declared::Asset { .. })
        ));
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

    proptest::proptest! {
        /// Any wei amount prints as an ETH string that parses back to the same wei, and
        /// `eth` never panics, whatever it is given.
        #[test]
        fn eth_amounts_round_trip(lo in proptest::num::u128::ANY, hi in proptest::num::u128::ANY, s in proptest::prelude::any::<String>()) {
            let wei = (U256::from(hi) << 128usize) | U256::from(lo);
            if !wei.is_zero() {
                proptest::prop_assert_eq!(eth(&fmt_eth(wei)).unwrap(), wei);
            }
            let _ = eth(&s);
        }
    }
}
