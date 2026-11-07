//! f010202. Everything that talks to the chain, via the `cast` binary (no shell).

use anyhow::Result;

use crate::types::{Network, Preflight, Receipt, ResolvedTx};

/// `sepolia` (POLICY_RPC_URL overrides the RPC) or `anvil`. Anything else is an error.
pub fn network(_name: &str) -> Result<Network> {
    todo!("f010202")
}

/// Chain-id check, balance, gas estimate and price. Errors if funds can't cover amount + gas.
pub fn preflight(_tx: &ResolvedTx, _net: &Network) -> Result<Preflight> {
    todo!("f010202")
}

/// `cast send` with --account (never --private-key); parses the receipt.
pub fn send(_tx: &ResolvedTx, _net: &Network) -> Result<Receipt> {
    todo!("f010202")
}
