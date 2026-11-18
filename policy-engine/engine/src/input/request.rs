//! `intent: "request"`: ask a counterparty to pay the user, then mark it paid or cancel it.
//! `action` is `create` (the default), `mark_paid` or `cancel`. A create takes `wallet` (the
//! user's own wallet that receives; section 1's `payer` name rules), `counterparty` (who is
//! asked; section 1's `payee` rules), `amount` and an optional `asset` (absent = ETH; a token
//! in `token::ASSETS` puts `amount` in its decimals, D136).
//! `mark_paid` and `cancel` take only `id`, the engine's number for the request.
//! Nothing is sent or signed: the engine records the request and builds a payment link.

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::types::{Declared, PaymentRequest, Request};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[allow(dead_code)] // read by the envelope; declared so deny_unknown_fields accepts it
    intent: String,
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    wallet: Option<String>,
    #[serde(default)]
    counterparty: Option<String>,
    #[serde(default)]
    amount: Option<String>,
    #[serde(default)]
    asset: Option<String>,
    #[serde(default)]
    id: Option<i64>,
}

fn need(field: Option<String>, name: &str) -> Result<String> {
    field.with_context(|| format!("missing field `{name}`"))
}

pub fn parse(json: &str) -> Result<Request> {
    let raw: Raw = serde_json::from_str(json)?;
    match raw.action.as_deref().unwrap_or("create") {
        "create" => {
            if raw.id.is_some() {
                bail!("id is only for actions \"mark_paid\" and \"cancel\"");
            }
        }
        action @ ("mark_paid" | "cancel") => {
            if raw.wallet.is_some()
                || raw.counterparty.is_some()
                || raw.amount.is_some()
                || raw.asset.is_some()
            {
                bail!("{action} takes only id");
            }
            let id = raw.id.context("missing field `id`")?;
            if id < 1 {
                bail!("id: {id} is not a request number");
            }
            return Ok(Request::PaymentRequest(if action == "cancel" {
                PaymentRequest::Cancel { id }
            } else {
                PaymentRequest::MarkPaid { id }
            }));
        }
        other => bail!("action: {other:?} is not \"create\", \"mark_paid\" or \"cancel\""),
    }
    let wallet = super::name(&need(raw.wallet, "wallet")?).context("wallet")?;
    let counterparty =
        super::payee(&need(raw.counterparty, "counterparty")?).context("counterparty")?;
    let amount = need(raw.amount, "amount")?;
    let asset = match raw.asset.as_deref() {
        Some(a) => super::asset(a).context("asset")?,
        None => "ETH".to_string(),
    };
    let token = match asset.as_str() {
        "ETH" => None,
        a => match crate::token::asset(a) {
            Some(t) => Some(t),
            None => {
                // Not a token the engine lists: check the shape only.
                super::decimal(&amount).context("amount")?;
                return Ok(Request::Declared(Declared::RequestAsset { asset }));
            }
        },
    };
    let amount_wei = match token {
        Some(t) => super::units(&amount, t.decimals, t.symbol),
        None => super::eth(&amount),
    }
    .context("amount")?;
    Ok(Request::PaymentRequest(PaymentRequest::Create {
        wallet,
        counterparty,
        amount_wei,
        asset: token.map(|t| t.symbol),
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
            Request::PaymentRequest(PaymentRequest::Create {
                wallet: "savings".into(),
                counterparty: PayeeRef::Name("alice".into()),
                amount_wei: U256::from(500_000_000_000_000_000u64),
                asset: None,
            })
        );
        let explicit = parse(&body(
            r#""action":"create","wallet":"savings","counterparty":"alice","amount":"0.5""#,
        ))
        .unwrap();
        assert!(matches!(
            explicit,
            Request::PaymentRequest(PaymentRequest::Create { .. })
        ));
    }

    #[test]
    fn mark_paid_and_cancel_take_only_an_id() {
        assert_eq!(
            parse(&body(r#""action":"cancel","id":3"#)).unwrap(),
            Request::PaymentRequest(PaymentRequest::Cancel { id: 3 })
        );
        assert_eq!(
            parse(&body(r#""action":"mark_paid","id":4"#)).unwrap(),
            Request::PaymentRequest(PaymentRequest::MarkPaid { id: 4 })
        );
        for (fields, want) in [
            (r#""action":"cancel""#, "missing field `id`"),
            (r#""action":"mark_paid""#, "missing field `id`"),
            (r#""action":"cancel","id":0"#, "not a request number"),
            (r#""action":"mark_paid","id":"3""#, "expected i64"),
            (
                r#""action":"cancel","id":3,"counterparty":"alice""#,
                "cancel takes only id",
            ),
            (
                r#""action":"mark_paid","id":3,"amount":"1""#,
                "mark_paid takes only id",
            ),
            (
                r#""wallet":"savings","counterparty":"alice","amount":"1","id":3"#,
                "only for actions",
            ),
            (r#""action":"refund","id":3"#, "is not \"create\""),
        ] {
            let e = format!("{:#}", parse(&body(fields)).unwrap_err());
            assert!(e.contains(want), "{fields}: {e}");
        }
    }

    #[test]
    fn address_counterparty_and_explicit_eth() {
        let fields = format!(
            r#""wallet":"savings","counterparty":"{CHECKSUMMED}","amount":"2","asset":"eth""#
        );
        let Request::PaymentRequest(PaymentRequest::Create {
            counterparty,
            amount_wei,
            ..
        }) = parse(&body(&fields)).unwrap()
        else {
            panic!("not a payment request");
        };
        assert!(matches!(counterparty, PayeeRef::Address(_)));
        assert_eq!(amount_wei, U256::from(2_000_000_000_000_000_000u64));
    }

    #[test]
    fn usdt_amount_is_in_its_six_decimals() {
        let r = parse(&body(
            r#""wallet":"savings","counterparty":"alice","amount":"20.25","asset":"usdt""#,
        ))
        .unwrap();
        assert_eq!(
            r,
            Request::PaymentRequest(PaymentRequest::Create {
                wallet: "savings".into(),
                counterparty: PayeeRef::Name("alice".into()),
                amount_wei: U256::from(20_250_000u64),
                asset: Some("USDT"),
            })
        );
        let e = format!(
            "{:#}",
            parse(&body(
                r#""wallet":"savings","counterparty":"alice","amount":"0.0000001","asset":"USDT""#
            ))
            .unwrap_err()
        );
        assert!(e.contains("USDT has 6"), "{e}");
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
                // `alice.eth` is an ENS counterparty since D106; other suffixes still aren't.
                r#""wallet":"savings","counterparty":"alice.xyz","amount":"1""#.into(),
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
