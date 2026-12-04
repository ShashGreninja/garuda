//! Records each Cedar decision of a request (D204): who, what, the totals it read, the rules
//! that decided and the policy's hash. Collected on the connection while the request runs and
//! written with its outcome by `daemon::submit`, so a denial is recorded like an allow.

use super::conn::Conn;
use crate::policy::{self, Verdict};
use crate::storage::NewDecision;
use crate::types::ResolvedTx;

pub fn record(c: &mut Conn, tx: &ResolvedTx, v: &Verdict, password_verified: bool) {
    c.decisions.push(NewDecision {
        decided_at: crate::store::now(),
        policy_sha256: policy::sha256(),
        allowed: v.allowed,
        password_verified,
        payer_address: format!("{:#x}", tx.payer_address),
        payee_address: format!("{:#x}", tx.payee_address),
        asset: tx.asset.symbol().to_string(),
        amount_atomic: tx.amount_wei.to_string(),
        week_total: tx.week_total_wei.to_string(),
        wallet_week_total: tx
            .policy
            .wallet_week_total_wei
            .max(tx.amount_wei)
            .to_string(),
        rules: v.rules.clone(),
    });
}
