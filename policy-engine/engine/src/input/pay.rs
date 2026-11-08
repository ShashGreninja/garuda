//! `intent: "pay"`: one payer, parallel `payees` / `amounts` lists.

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::types::PayRequest;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[allow(dead_code)] // read by the envelope; declared so deny_unknown_fields accepts it
    intent: String,
    payer: String,
    payees: Vec<String>,
    amounts: Vec<String>,
}

pub fn parse(json: &str) -> Result<PayRequest> {
    let raw: Raw = serde_json::from_str(json)?;
    Ok(PayRequest {
        payer: super::name(&raw.payer).context("payer")?,
        payments: super::payments(&raw.payees, &raw.amounts, &[])?,
    })
}
