//! Token metadata: read name / symbol / decimals once per token via eth_call at "latest".

use serde_json::{json, Value};

use super::write::Writer;
use crate::rpc::Rpc;
use crate::util::{hex_str, unhex};

const NAME: &str = "0x06fdde03";
const SYMBOL: &str = "0x95d89b41";
const DECIMALS: &str = "0x313ce567";

pub fn pending(w: &mut Writer, limit: i64) -> anyhow::Result<Vec<(i64, Vec<u8>)>> {
    let rows = w.conn.query(
        "SELECT t.token_id, a.addr FROM tokens t JOIN addresses a ON a.id = t.token_id
         WHERE NOT t.meta_checked ORDER BY t.token_id LIMIT $1",
        &[&limit],
    )?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
}

pub struct Meta {
    pub name: Option<String>,
    pub symbol: Option<String>,
    pub decimals: Option<i64>,
}

pub async fn fetch(rpc: &Rpc, tokens: &[(i64, Vec<u8>)]) -> anyhow::Result<Vec<(i64, Meta)>> {
    let mut calls = Vec::new();
    for (_, addr) in tokens {
        let to = hex_str(addr);
        for sel in [NAME, SYMBOL, DECIMALS] {
            calls.push(("eth_call", json!([{"to": to, "data": sel}, "latest"])));
        }
    }
    let res = rpc.batch_lenient(&calls).await?;
    Ok(tokens
        .iter()
        .enumerate()
        .map(|(i, (id, _))| {
            let get = |k: usize| res[3 * i + k].as_ref().ok().and_then(Value::as_str).and_then(|s| unhex(s).ok());
            (
                *id,
                Meta {
                    name: get(0).and_then(|b| abi_string(&b)),
                    symbol: get(1).and_then(|b| abi_string(&b)),
                    decimals: get(2).and_then(|b| abi_uint_small(&b)),
                },
            )
        })
        .collect())
}

pub fn store(w: &mut Writer, metas: &[(i64, Meta)]) -> anyhow::Result<()> {
    w.conn.tx(|c| {
        for (id, m) in metas {
            c.execute(
                "UPDATE tokens SET name = $2, symbol = $3, decimals = $4, meta_checked = TRUE WHERE token_id = $1",
                &[id, &m.name, &m.symbol, &m.decimals],
            )?;
        }
        Ok(())
    })
}

/// ABI `string` return value, or a `bytes32` string (older tokens).
pub fn abi_string(b: &[u8]) -> Option<String> {
    let raw: Vec<u8> = if b.len() >= 64 {
        let off = word_usize(&b[0..32])?;
        let len = word_usize(b.get(off..off + 32)?)?;
        b.get(off + 32..off + 32 + len)?.to_vec()
    } else if b.len() == 32 {
        b.iter().copied().take_while(|&c| c != 0).collect()
    } else {
        return None;
    };
    let s: String = String::from_utf8_lossy(&raw).chars().filter(|c| !c.is_control()).take(64).collect();
    (!s.is_empty()).then_some(s)
}

fn word_usize(w: &[u8]) -> Option<usize> {
    if w.len() != 32 || w[..24].iter().any(|&x| x != 0) {
        return None;
    }
    Some(u64::from_be_bytes(w[24..32].try_into().ok()?) as usize)
}

pub fn abi_uint_small(b: &[u8]) -> Option<i64> {
    if b.len() < 32 {
        return None;
    }
    let v = word_usize(&b[..32])?;
    (v <= 255).then_some(v as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn encode_string(s: &str) -> Vec<u8> {
        let mut out = vec![0u8; 64];
        out[31] = 32;
        out[63] = s.len() as u8;
        let mut data = s.as_bytes().to_vec();
        data.resize(s.len().div_ceil(32) * 32, 0);
        out.extend(data);
        out
    }

    #[test]
    fn decodes() {
        assert_eq!(abi_string(&encode_string("Test USD")).as_deref(), Some("Test USD"));
        let mut b32 = b"MKR".to_vec();
        b32.resize(32, 0);
        assert_eq!(abi_string(&b32).as_deref(), Some("MKR"));
        let mut dec = vec![0u8; 32];
        dec[31] = 18;
        assert_eq!(abi_uint_small(&dec), Some(18));
        assert_eq!(abi_string(&[1, 2, 3]), None);
    }
}
