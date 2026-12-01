//! `intent: "pay"`: one payer, parallel `payees` / `amounts` lists, and optional parallel
//! `tags` (a suggestion per payment, or null) and `assets` (absent = all ETH).

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::types::{Declared, PayRequest, Request};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[allow(dead_code)] // read by the envelope; declared so deny_unknown_fields accepts it
    intent: String,
    payer: String,
    payees: Vec<String>,
    amounts: Vec<String>,
    #[serde(default)]
    tags: Option<Vec<Option<String>>>,
    #[serde(default)]
    assets: Option<Vec<String>>,
}

pub fn parse(json: &str) -> Result<Request> {
    let raw: Raw = serde_json::from_str(json)?;
    let n = raw.payees.len();
    let tags = raw.tags.unwrap_or_else(|| vec![None; n]);
    let assets = raw.assets.unwrap_or_else(|| vec!["ETH".into(); n]);
    let lens = [("tags", tags.len()), ("assets", assets.len())];
    if assets.len() != n {
        // Lists are length-checked before any element is parsed.
        super::payments(&raw.payees, &raw.amounts, &[], &lens)?;
    }
    // ETH and the pinned tokens are paid (D165); any other symbol is `unsupported`.
    let assets = match super::known_assets(&assets)? {
        Ok(a) => a,
        Err(asset) => {
            super::payments(&raw.payees, &raw.amounts, &[], &lens)?;
            return Ok(Request::Declared(Declared::Asset { asset }));
        }
    };
    let payments = super::payments(&raw.payees, &raw.amounts, &assets, &lens)?;
    let payer = super::name(&raw.payer).context("payer")?;
    let tags = super::tags(&tags)?;
    Ok(Request::Pay(PayRequest {
        payer,
        payments,
        tags,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pay(rest: &str) -> Result<Request> {
        parse(&format!(
            r#"{{"intent":"pay","payer":"savings","payees":["alice","bob"],"amounts":["1","2"]{rest}}}"#
        ))
    }

    #[test]
    fn tags_and_assets_follow_the_payees() {
        let Request::Pay(r) = pay("").unwrap() else {
            panic!("not pay")
        };
        assert_eq!(r.tags, [None, None]);
        let Request::Pay(r) = pay(r#","tags":[" Rent ",null],"assets":["eth","ETH"]"#).unwrap()
        else {
            panic!("not pay")
        };
        assert_eq!(r.tags, [Some("rent".into()), None]);
        // A tag follows the name rules, and names its index.
        let e = format!("{:#}", pay(r#","tags":[null,"rent!"]"#).unwrap_err());
        assert!(e.contains("tags[1]"), "{e}");
        // Any asset the engine doesn't pin (ETH, USDC, USDT; D165, D166) is declared, never
        // paid as ETH.
        assert!(matches!(
            pay(r#","assets":["ETH","dai"]"#).unwrap(),
            Request::Declared(Declared::Asset { asset }) if asset == "DAI"
        ));
        assert!(matches!(
            pay(r#","assets":["ETH","usdc"]"#).unwrap(),
            Request::Pay(_)
        ));
        let e = format!("{:#}", pay(r#","assets":["ETH","U$D"]"#).unwrap_err());
        assert!(e.contains("assets[1]"), "{e}");
    }
}
