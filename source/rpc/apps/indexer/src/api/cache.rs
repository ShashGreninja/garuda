//! Byte-bounded LRU of Geth replies for mined, final transactions and blocks.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use moka::sync::Cache;
use serde_json::Value;

use crate::util::hex_u64;

struct Entry {
    block: u64,
    result: Value,
    size: u32,
}

pub struct GethCache {
    inner: Cache<String, Arc<Entry>>,
    max_bytes: u64,
    hits: AtomicU64,
    misses: AtomicU64,
}

pub const CACHED_METHODS: &[&str] = &[
    "eth_getTransactionByHash",
    "eth_getTransactionReceipt",
    "eth_getBlockByHash",
    "eth_getBlockByNumber",
    "eth_getBlockReceipts",
];

fn norm_hash(v: &Value) -> Option<String> {
    let s = v.as_str()?;
    (s.len() == 66 && s.starts_with("0x")).then(|| s.to_ascii_lowercase())
}

fn norm_number(v: &Value) -> Option<u64> {
    let s = v.as_str()?;
    let h = s.strip_prefix("0x")?;
    u64::from_str_radix(h, 16).ok()
}

/// Cache key for a request, or None if this request can never be cached (tags, bad params).
pub fn key(method: &str, params: &Value) -> Option<String> {
    let p = params.as_array()?;
    let full = || p.get(1).and_then(Value::as_bool).unwrap_or(false);
    match method {
        "eth_getTransactionByHash" | "eth_getTransactionReceipt" => Some(format!("{method}|{}", norm_hash(p.first()?)?)),
        "eth_getBlockByHash" => Some(format!("{method}|{}|{}", norm_hash(p.first()?)?, full())),
        "eth_getBlockByNumber" => Some(format!("{method}|{}|{}", norm_number(p.first()?)?, full())),
        "eth_getBlockReceipts" => {
            let a = p.first()?;
            if let Some(h) = norm_hash(a) {
                Some(format!("{method}|h{h}"))
            } else {
                Some(format!("{method}|n{}", norm_number(a)?))
            }
        }
        _ => None,
    }
}

/// Block number a result belongs to, if it is a mined object.
fn result_block(method: &str, params: &Value, result: &Value) -> Option<u64> {
    match method {
        "eth_getTransactionByHash" | "eth_getTransactionReceipt" => hex_u64(result.get("blockNumber")?).ok(),
        "eth_getBlockByHash" | "eth_getBlockByNumber" => hex_u64(result.get("number")?).ok(),
        "eth_getBlockReceipts" => {
            let arr = result.as_array()?;
            match arr.first() {
                Some(r) => hex_u64(r.get("blockNumber")?).ok(),
                None => norm_number(params.as_array()?.first()?), // empty block: only known by number
            }
        }
        _ => None,
    }
}

impl GethCache {
    pub fn new(max_bytes: u64) -> Self {
        let inner = Cache::builder()
            .max_capacity(max_bytes.max(1))
            .weigher(|_k: &String, v: &Arc<Entry>| v.size)
            .support_invalidation_closures()
            .build();
        GethCache { inner, max_bytes, hits: AtomicU64::new(0), misses: AtomicU64::new(0) }
    }

    pub fn get(&self, key: &str) -> Option<Value> {
        match self.inner.get(key) {
            Some(e) => {
                self.hits.fetch_add(1, Ordering::Relaxed);
                Some(e.result.clone())
            }
            None => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    /// Store `result` if it is a mined object at or below `final_block`.
    pub fn maybe_put(&self, key: String, method: &str, params: &Value, result: &Value, final_block: u64) -> bool {
        if final_block == 0 || result.is_null() {
            return false;
        }
        let Some(block) = result_block(method, params, result) else { return false };
        if block > final_block {
            return false;
        }
        let size = serde_json::to_vec(result).map(|v| v.len()).unwrap_or(0) + key.len() + 64;
        let size = u32::try_from(size).unwrap_or(u32::MAX);
        if u64::from(size) > self.max_bytes / 4 {
            return false; // don't let one huge block evict everything
        }
        self.inner.insert(key, Arc::new(Entry { block, result: result.clone(), size }));
        true
    }

    pub fn invalidate_above(&self, block: u64) {
        let _ = self.inner.invalidate_entries_if(move |_, e| e.block > block);
        self.inner.run_pending_tasks();
    }

    pub fn clear(&self) {
        self.inner.invalidate_all();
        self.inner.run_pending_tasks();
    }

    pub fn stats(&self) -> Value {
        self.inner.run_pending_tasks();
        let hits = self.hits.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        serde_json::json!({
            "entries": self.inner.entry_count(),
            "bytes": self.inner.weighted_size(),
            "max_bytes": self.max_bytes,
            "hits": hits,
            "misses": misses,
            "hit_rate": if hits + misses == 0 { 0.0 } else { hits as f64 / (hits + misses) as f64 },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys() {
        let h = format!("0x{}", "AB".repeat(32));
        assert_eq!(key("eth_getTransactionByHash", &json!([h])).unwrap(), format!("eth_getTransactionByHash|0x{}", "ab".repeat(32)));
        assert!(key("eth_getBlockByNumber", &json!(["latest", false])).is_none());
        assert_eq!(key("eth_getBlockByNumber", &json!(["0x10", true])).unwrap(), "eth_getBlockByNumber|16|true");
        assert!(key("eth_getBalance", &json!(["0x00", "latest"])).is_none());
    }

    #[test]
    fn only_final_mined_results() {
        let c = GethCache::new(1 << 20);
        let p = json!(["0x10", false]);
        let k = key("eth_getBlockByNumber", &p).unwrap();
        assert!(!c.maybe_put(k.clone(), "eth_getBlockByNumber", &p, &json!({"number": "0x10"}), 15));
        assert!(!c.maybe_put(k.clone(), "eth_getBlockByNumber", &p, &Value::Null, 100));
        assert!(c.maybe_put(k.clone(), "eth_getBlockByNumber", &p, &json!({"number": "0x10"}), 16));
        assert!(c.get(&k).is_some());
        c.invalidate_above(15);
        assert!(c.get(&k).is_none());
    }
}
