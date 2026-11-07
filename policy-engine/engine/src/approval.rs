//! f010202. Approval screen, built only from resolved data (never LLM text).

use anyhow::Result;

use crate::types::{Network, Preflight, ResolvedTx};

/// Plain-English summary plus a before/after figure. Pure, so it can be snapshot-tested.
pub fn render(_tx: &ResolvedTx, _pre: &Preflight, _net: &Network) -> String {
    todo!("f010202")
}

/// `[y] send / [n] cancel`, defaulting to cancel.
pub fn confirm() -> Result<bool> {
    todo!("f010202")
}
