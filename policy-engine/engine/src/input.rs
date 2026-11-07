//! f010201. Parses output.json: `{"payer": name, "payee": name | 0x-address, "amount": ETH string}`.

use std::path::Path;

use anyhow::Result;

use crate::types::Request;

pub fn load(_path: &Path) -> Result<Request> {
    todo!("f010201: strict parse, classify payee, ETH string -> wei")
}
