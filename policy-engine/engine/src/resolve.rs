//! f010201. Payer/payee names -> addresses and caps, prompting for unknown payees.

use anyhow::Result;

use crate::store::Store;
use crate::types::{Request, ResolvedTx};

pub fn resolve(_req: &Request, _store: &mut Store, _chain_id: u64) -> Result<ResolvedTx> {
    todo!("f010201")
}
