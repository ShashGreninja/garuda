//! f010201. Cedar evaluation. Fails closed: any Cedar error is a denial.

use anyhow::Result;

use crate::types::ResolvedTx;

pub fn allows(_tx: &ResolvedTx, _password_verified: bool) -> Result<bool> {
    todo!("f010201")
}
