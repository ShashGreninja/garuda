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
    let payments = super::payments(&raw.payees, &raw.amounts, &lens)?;
    let payer = super::name(&raw.payer).context("payer")?;
    let tags = super::tags(&tags)?;
    if let Some(asset) = super::non_eth(&assets)? {
        return Ok(Request::Declared(Declared::Asset { asset }));
    }
    Ok(Request::Pay(PayRequest {
        payer,
        payments,
        tags,
    }))
}
