//! Geth JSON-RPC client: single calls, batches, raw forwarding.

use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use serde_json::{json, Value};

#[derive(Clone)]
pub struct Rpc {
    http: reqwest::Client,
    url: String,
}

impl Rpc {
    pub fn new(url: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .pool_max_idle_per_host(16)
            .build()
            .expect("http client");
        Rpc { http, url: url.into() }
    }

    async fn post(&self, body: &Value) -> anyhow::Result<Value> {
        let resp = self.http.post(&self.url).json(body).send().await?.error_for_status()?;
        Ok(resp.json().await?)
    }

    pub async fn call(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        let resp = self.post(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).await?;
        extract(resp).with_context(|| method.to_string())
    }

    /// One HTTP request, many calls; each result in call order (per-call errors kept).
    pub async fn batch_lenient(&self, calls: &[(&str, Value)]) -> anyhow::Result<Vec<Result<Value, String>>> {
        if calls.is_empty() {
            return Ok(vec![]);
        }
        let body: Vec<Value> = calls
            .iter()
            .enumerate()
            .map(|(i, (m, p))| json!({"jsonrpc": "2.0", "id": i, "method": m, "params": p}))
            .collect();
        let items = match self.post(&Value::Array(body)).await? {
            Value::Array(a) => a,
            other => bail!("batch rejected: {other}"),
        };
        let mut out: Vec<Option<Result<Value, String>>> = vec![None; calls.len()];
        for item in items {
            let id = item["id"].as_u64().ok_or_else(|| anyhow!("batch item without id"))? as usize;
            let slot = out.get_mut(id).ok_or_else(|| anyhow!("batch id {id} out of range"))?;
            *slot = Some(extract(item).map_err(|e| e.to_string()));
        }
        Ok(out
            .into_iter()
            .enumerate()
            .map(|(i, v)| v.unwrap_or_else(|| Err(format!("no response for {}", calls[i].0))))
            .collect())
    }

    /// Batch where any per-call error fails the whole batch.
    pub async fn batch(&self, calls: &[(&str, Value)]) -> anyhow::Result<Vec<Value>> {
        self.batch_lenient(calls)
            .await?
            .into_iter()
            .enumerate()
            .map(|(i, r)| r.map_err(|e| anyhow!("{}: {e}", calls[i].0)))
            .collect()
    }

    /// Forward a client's JSON-RPC body (single or batch) unchanged and return Geth's reply.
    pub async fn forward(&self, body: &Value) -> anyhow::Result<Value> {
        self.post(body).await
    }
}

fn extract(mut v: Value) -> anyhow::Result<Value> {
    if let Some(e) = v.get("error") {
        bail!("rpc error: {e}");
    }
    Ok(v["result"].take())
}
