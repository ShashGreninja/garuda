//! Fetch blocks + receipts from Geth and decode them into rows.

use std::collections::HashMap;

use alloy_primitives::U256;
use anyhow::{anyhow, bail, Context};
use serde_json::{json, Value};

use crate::rpc::Rpc;
use crate::util::{hex_addr, hex_h256, hex_u128, hex_u256, hex_u64, topic_addr, unhex, Addr, H256};

/// keccak256("Transfer(address,address,uint256)")
pub const TRANSFER_TOPIC: &str = "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";

#[derive(Clone, Debug)]
pub struct BlockData {
    pub number: u64,
    pub hash: H256,
    pub parent_hash: H256,
    pub ts: u64,
    pub miner: Addr,
    pub gas_used: u64,
    pub gas_limit: u64,
    pub base_fee: Option<u128>,
    pub blob_gas_used: Option<u64>,
    pub txs: Vec<TxData>,
    pub withdrawals: Vec<WdData>,
    pub transfers: Vec<XferData>,
}

#[derive(Clone, Debug)]
pub struct TxData {
    pub index: u32,
    pub hash: H256,
    pub from: Addr,
    pub to: Option<Addr>,
    pub created: Option<Addr>,
    pub nonce: u64,
    pub value: U256,
    pub ty: u8,
    pub gas_used: u64,
    pub gas_price: u128,
    pub priority_fee: Option<u128>,
    pub success: bool,
    pub selector: Option<[u8; 4]>,
}

impl TxData {
    pub fn fee(&self) -> U256 {
        U256::from(self.gas_used) * U256::from(self.gas_price)
    }
}

#[derive(Clone, Debug)]
pub struct WdData {
    pub position: u32,
    pub validator: u64,
    pub address: Addr,
    pub amount_gwei: u64,
}

#[derive(Clone, Debug)]
pub struct XferData {
    pub log_index: u32,
    pub tx_index: u32,
    pub token: Addr,
    pub from: Addr,
    pub to: Addr,
    /// ERC-20 amount (None for ERC-721).
    pub amount: Option<U256>,
    /// ERC-721 token id (None for ERC-20).
    pub nft_id: Option<U256>,
}

impl XferData {
    pub fn kind(&self) -> i64 {
        if self.nft_id.is_some() {
            721
        } else {
            20
        }
    }
}

pub async fn fetch_range(rpc: &Rpc, start: u64, end: u64) -> anyhow::Result<Vec<BlockData>> {
    let mut calls = Vec::with_capacity(((end - start + 1) * 2) as usize);
    for n in start..=end {
        let tag = format!("0x{n:x}");
        calls.push(("eth_getBlockByNumber", json!([tag, true])));
        calls.push(("eth_getBlockReceipts", json!([tag])));
    }
    let res = rpc.batch(&calls).await?;
    let mut out = Vec::with_capacity((end - start + 1) as usize);
    for (i, n) in (start..=end).enumerate() {
        let block = &res[2 * i];
        if block.is_null() {
            bail!("block {n} not available");
        }
        out.push(decode_block(block, &res[2 * i + 1]).with_context(|| format!("decode block {n}"))?);
    }
    Ok(out)
}

pub fn decode_block(block: &Value, receipts: &Value) -> anyhow::Result<BlockData> {
    let number = hex_u64(&block["number"])?;
    let base_fee = opt(&block["baseFeePerGas"], hex_u128)?;
    let receipts: HashMap<String, &Value> = receipts
        .as_array()
        .ok_or_else(|| anyhow!("receipts missing"))?
        .iter()
        .filter_map(|r| Some((r["transactionHash"].as_str()?.to_ascii_lowercase(), r)))
        .collect();

    let mut txs = Vec::new();
    let mut transfers = Vec::new();
    for (pos, tx) in block["transactions"].as_array().ok_or_else(|| anyhow!("no tx list"))?.iter().enumerate() {
        let hash_s = tx["hash"].as_str().ok_or_else(|| anyhow!("tx without hash"))?;
        let r = receipts.get(&hash_s.to_ascii_lowercase()).ok_or_else(|| anyhow!("no receipt for {hash_s}"))?;
        let index = opt(&tx["transactionIndex"], hex_u64)?.unwrap_or(pos as u64) as u32;
        let gas_price = match opt(&r["effectiveGasPrice"], hex_u128)? {
            Some(p) => p,
            None => opt(&tx["gasPrice"], hex_u128)?.unwrap_or(0),
        };
        let input = tx["input"].as_str().map(unhex).transpose()?.unwrap_or_default();
        let selector = (input.len() >= 4).then(|| [input[0], input[1], input[2], input[3]]);
        txs.push(TxData {
            index,
            hash: hex_h256(&tx["hash"])?,
            from: hex_addr(&tx["from"])?,
            to: opt(&tx["to"], hex_addr)?,
            created: opt(&r["contractAddress"], hex_addr)?,
            nonce: hex_u64(&tx["nonce"])?,
            value: hex_u256(&tx["value"])?,
            ty: opt(&tx["type"], hex_u64)?.unwrap_or(0) as u8,
            gas_used: hex_u64(&r["gasUsed"])?,
            gas_price,
            priority_fee: base_fee.map(|b| gas_price.saturating_sub(b)),
            success: opt(&r["status"], hex_u64)?.unwrap_or(1) == 1,
            selector,
        });
        for log in r["logs"].as_array().into_iter().flatten() {
            if let Some(x) = decode_transfer(log, index)? {
                transfers.push(x);
            }
        }
    }

    let mut withdrawals = Vec::new();
    for (pos, w) in block["withdrawals"].as_array().into_iter().flatten().enumerate() {
        withdrawals.push(WdData {
            position: pos as u32,
            validator: hex_u64(&w["validatorIndex"])?,
            address: hex_addr(&w["address"])?,
            amount_gwei: hex_u64(&w["amount"])?,
        });
    }

    Ok(BlockData {
        number,
        hash: hex_h256(&block["hash"])?,
        parent_hash: hex_h256(&block["parentHash"])?,
        ts: hex_u64(&block["timestamp"])?,
        miner: hex_addr(&block["miner"])?,
        gas_used: hex_u64(&block["gasUsed"])?,
        gas_limit: hex_u64(&block["gasLimit"])?,
        base_fee,
        blob_gas_used: opt(&block["blobGasUsed"], hex_u64)?,
        txs,
        withdrawals,
        transfers,
    })
}

/// ERC-20: 3 topics + 32-byte data. ERC-721: 4 topics (token id indexed) + empty data.
fn decode_transfer(log: &Value, tx_index: u32) -> anyhow::Result<Option<XferData>> {
    let topics = match log["topics"].as_array() {
        Some(t) if !t.is_empty() => t,
        _ => return Ok(None),
    };
    if !topics[0].as_str().is_some_and(|t| t.eq_ignore_ascii_case(TRANSFER_TOPIC)) {
        return Ok(None);
    }
    if log["removed"].as_bool() == Some(true) {
        return Ok(None);
    }
    let data = log["data"].as_str().map(unhex).transpose()?.unwrap_or_default();
    let (amount, nft_id) = match (topics.len(), data.len()) {
        (3, 32) => (Some(U256::from_be_slice(&data)), None),
        (4, 0) => (None, Some(U256::from_be_bytes(hex_h256(&topics[3])?))),
        _ => return Ok(None), // non-standard Transfer event
    };
    Ok(Some(XferData {
        log_index: hex_u64(&log["logIndex"])? as u32,
        tx_index,
        token: hex_addr(&log["address"])?,
        from: topic_addr(&topics[1])?,
        to: topic_addr(&topics[2])?,
        amount,
        nft_id,
    }))
}

fn opt<T>(v: &Value, f: impl Fn(&Value) -> anyhow::Result<T>) -> anyhow::Result<Option<T>> {
    if v.is_null() {
        Ok(None)
    } else {
        f(v).map(Some)
    }
}
