//! `intent: "pay"`: one payer, parallel `payees` / `amounts` lists, and optional parallel
//! `tags` (a suggestion per payment, or null) and `assets` (absent = all ETH; a token is
//! resolved by symbol in the engine's table, D101).

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::types::{PayRequest, Request};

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
    let assets = (assets.iter().enumerate())
        .map(|(i, a)| super::asset(a).with_context(|| format!("assets[{i}]")))
        .collect::<Result<Vec<_>>>()?;
    Ok(Request::Pay(PayRequest {
        payer,
        payments,
        tags,
        // All ETH is the plain form, so ETH-only requests stay exactly as before.
        assets: if assets.iter().all(|a| a == "ETH") {
            Vec::new()
        } else {
            assets
        },
    }))
}
