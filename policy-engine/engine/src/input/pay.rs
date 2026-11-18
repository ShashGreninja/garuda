//! `intent: "pay"`: one payer, parallel `payees` / `amounts` lists, and optional parallel
//! `tags` (a suggestion per payment, or null) and `assets` (absent = all ETH). Every entry of
//! `assets` names the same asset (D136): ETH, or a token in `token::ASSETS`, whose amounts
//! are then in that token's decimals. A symbol the engine doesn't list is `unsupported`.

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
    let asset = match super::one_asset(&assets)? {
        Ok(a) => a,
        Err(asset) => {
            // Not a token the engine lists: check the rest of the shape, then `unsupported`.
            super::payments(&raw.payees, &raw.amounts, &lens, None)?;
            super::name(&raw.payer).context("payer")?;
            super::tags(&tags)?;
            return Ok(Request::Declared(Declared::Asset { asset }));
        }
    };
    let payments = super::payments(&raw.payees, &raw.amounts, &lens, asset)?;
    let payer = super::name(&raw.payer).context("payer")?;
    let tags = super::tags(&tags)?;
    Ok(Request::Pay(PayRequest {
        payer,
        payments,
        tags,
        asset: asset.map(|a| a.symbol),
    }))
}
