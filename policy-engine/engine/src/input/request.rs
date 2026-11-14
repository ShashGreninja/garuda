//! `intent: "request"`: ask a counterparty to pay the user. `wallet` is the user's own
//! wallet that would receive (section 1's `payer` name rules), `counterparty` is who is
//! asked (section 1's `payee` rules), `amount` is ETH, `asset` is optional (absent = ETH).
//! Nothing is sent or signed: the engine records the request and builds a payment link.

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::types::{Declared, PaymentRequest, Request};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[allow(dead_code)] // read by the envelope; declared so deny_unknown_fields accepts it
    intent: String,
    wallet: String,
    counterparty: String,
    amount: String,
    #[serde(default)]
    asset: Option<String>,
}

pub fn parse(json: &str) -> Result<Request> {
    let raw: Raw = serde_json::from_str(json)?;
    let wallet = super::name(&raw.wallet).context("wallet")?;
    let counterparty = super::payee(&raw.counterparty).context("counterparty")?;
    let asset = match raw.asset.as_deref() {
        Some(a) => super::asset(a).context("asset")?,
        None => "ETH".to_string(),
    };
    if asset != "ETH" {
        // Decimals of other assets aren't known yet: check the shape only.
        super::decimal(&raw.amount).context("amount")?;
        return Ok(Request::Declared(Declared::RequestAsset { asset }));
    }
    let amount_wei = super::eth(&raw.amount).context("amount")?;
    Ok(Request::PaymentRequest(PaymentRequest {
        wallet,
        counterparty,
        amount_wei,
    }))
}

#[cfg(test)]
mod tests {
    use alloy_primitives::U256;

    use crate::input::parse;
    use crate::types::{Declared, PayeeRef, PaymentRequest, Request};

    const CHECKSUMMED: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";

    fn body(fields: &str) -> String {
        format!(r#"{{"intent":"request","requested_at":1,{fields}}}"#)
    }

    #[test]
    fn name_counterparty() {
        let r = parse(&body(
            r#""wallet":" Savings ","counterparty":"alice","amount":"0.5""#,
        ))
        .unwrap();
        assert_eq!(
            r,
            Request::PaymentRequest(PaymentRequest {
                wallet: "savings".into(),
                counterparty: PayeeRef::Name("alice".into()),
                amount_wei: U256::from(500_000_000_000_000_000u64),
            })
        );
    }

    #[test]
    fn address_counterparty_and_explicit_eth() {
        let fields = format!(
            r#""wallet":"savings","counterparty":"{CHECKSUMMED}","amount":"2","asset":"eth""#
        );
        let Request::PaymentRequest(r) = parse(&body(&fields)).unwrap() else {
            panic!("not a payment request");
        };
        assert!(matches!(r.counterparty, PayeeRef::Address(_)));
        assert_eq!(r.amount_wei, U256::from(2_000_000_000_000_000_000u64));
    }

    #[test]
    fn other_asset_is_declared() {
        let r = parse(&body(
            r#""wallet":"savings","counterparty":"alice","amount":"10","asset":"usdc""#,
        ))
        .unwrap();
        assert_eq!(
            r,
            Request::Declared(Declared::RequestAsset {
                asset: "USDC".into()
            })
        );
    }

    #[test]
    fn rejects_malformed_requests() {
        let wallet_address =
            format!(r#""wallet":"{CHECKSUMMED}","counterparty":"alice","amount":"1""#);
        let cases: Vec<(String, &str)> = vec![
            (
                r#""wallet":"savings","counterparty":"alice","amount":"0""#.into(),
                "more than 0",
            ),
            (
                r#""wallet":"savings","counterparty":"alice","amount":"0.5000000000000000001""#
                    .into(),
                "18 decimals",
            ),
            (
                r#""wallet":"savings","counterparty":"alice","amount":"1e18""#.into(),
                "plain ETH amount",
            ),
            (
                r#""wallet":"savings","counterparty":"alice","amount":0.5"#.into(),
                "expected a string",
            ),
            (
                r#""wallet":"savings","counterparty":"alice","amount":"10","asset":"usdc","extra":1"#
                    .into(),
                "unknown field",
            ),
            (
                r#""wallet":"savings","counterparty":"alice","amount":"0","asset":"usdc""#.into(),
                "amount",
            ),
            (
                r#""wallet":"savings","counterparty":"alice","amount":"1","asset":"us dc""#.into(),
                "asset",
            ),
            (wallet_address, "wallet"),
            (
                r#""wallet":"","counterparty":"alice","amount":"1""#.into(),
                "wallet",
            ),
            (
                r#""wallet":"savings","counterparty":"0x1234","amount":"1""#.into(),
                "counterparty",
            ),
            (
                r#""wallet":"savings","counterparty":"alice.eth","amount":"1""#.into(),
                "counterparty",
            ),
            (
                r#""wallet":"savings","counterparty":"alice","amount":"1","memo":"dinner""#.into(),
                "unknown field",
            ),
            (
                r#""wallet":"savings","payees":["alice"],"amounts":["1"]"#.into(),
                "unknown field",
            ),
            (
                r#""counterparty":"alice","amount":"1""#.into(),
                "missing field",
            ),
        ];
        for (fields, want) in cases {
            let e = match parse(&body(&fields)) {
                Ok(_) => panic!("{fields} must be rejected"),
                Err(e) => format!("{e:#}"),
            };
            assert!(e.contains(want), "{fields}: {e}");
        }
    }

    #[test]
    fn needs_requested_at() {
        let json = r#"{"intent":"request","wallet":"savings","counterparty":"alice","amount":"1"}"#;
        assert!(parse(json).is_err());
    }
}
