//! HTTP API. JSON-RPC 2.0 on `POST /`:
//! - `idx_*` methods are answered from the local database,
//! - cacheable Geth lookups are served from the response cache when possible,
//! - everything else is forwarded unchanged to Geth.

pub mod cache;
pub mod methods;
pub mod params;

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::rpc::Rpc;
use crate::state::Shared;

#[derive(Clone)]
pub struct App {
    pub sh: Arc<Shared>,
    pub geth: Rpc,
}

pub fn router(sh: Arc<Shared>, geth: Rpc) -> Router {
    Router::new()
        .route("/", get(index).post(rpc))
        .route("/health", get(health))
        .with_state(App { sh, geth })
}

async fn index(State(app): State<App>) -> Json<Value> {
    let stats = methods::call(&app.sh, "idx_stats", Value::Null).await;
    let sync = methods::call(&app.sh, "idx_syncStatus", Value::Null).await;
    Json(json!({
        "service": "ephemery indexer v2",
        "stats": stats.unwrap_or_else(|e| json!({"error": e.message()})),
        "sync": sync.unwrap_or_else(|e| json!({"error": e.message()})),
        "usage": "POST / with {\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"idx_…\",\"params\":[…]}; other methods are forwarded to Geth",
        "methods": methods::METHODS,
    }))
}

async fn health(State(app): State<App>) -> (StatusCode, Json<Value>) {
    match methods::call(&app.sh, "idx_syncStatus", Value::Null).await {
        Ok(s) => {
            let behind = s["blocks_behind"].as_u64().unwrap_or(u64::MAX);
            let code = if behind <= 5 { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
            (code, Json(s))
        }
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": e.message()}))),
    }
}

fn reply_ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn reply_err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}})
}

enum Route {
    Local,
    Cached(String),
    Forward,
}

fn route(req: &Value) -> Route {
    match req.get("method").and_then(Value::as_str) {
        None => Route::Local,
        Some(m) if m.starts_with("idx_") => Route::Local,
        Some(m) if cache::CACHED_METHODS.contains(&m) => match cache::key(m, req.get("params").unwrap_or(&Value::Null)) {
            Some(k) => Route::Cached(k),
            None => Route::Forward,
        },
        Some(_) => Route::Forward,
    }
}

async fn local(app: &App, req: &Value) -> Value {
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return reply_err(id, -32600, "invalid request: missing method");
    };
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    match methods::call(&app.sh, method, params).await {
        Ok(v) => reply_ok(id, v),
        Err(e) => reply_err(id, e.code(), e.message()),
    }
}

fn store_if_cacheable(app: &App, key: String, req: &Value, reply: &Value) {
    if reply.get("error").is_some() {
        return;
    }
    let (Some(method), Some(result)) = (req.get("method").and_then(Value::as_str), reply.get("result")) else { return };
    let params = req.get("params").unwrap_or(&Value::Null);
    app.sh.cache.maybe_put(key, method, params, result, app.sh.cache_final_block());
}

async fn rpc(State(app): State<App>, Json(body): Json<Value>) -> Json<Value> {
    match body {
        Value::Array(reqs) if reqs.is_empty() => Json(reply_err(Value::Null, -32600, "empty batch")),
        Value::Array(reqs) => Json(Value::Array(batch(&app, reqs).await)),
        single => Json(one(&app, single).await),
    }
}

async fn one(app: &App, req: Value) -> Value {
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    match route(&req) {
        Route::Local => local(app, &req).await,
        Route::Cached(key) => {
            if let Some(result) = app.sh.cache.get(&key) {
                return reply_ok(id, result);
            }
            match app.geth.forward(&req).await {
                Ok(reply) => {
                    store_if_cacheable(app, key, &req, &reply);
                    reply
                }
                Err(e) => reply_err(id, -32603, format!("geth unavailable: {e:#}")),
            }
        }
        Route::Forward => app
            .geth
            .forward(&req)
            .await
            .unwrap_or_else(|e| reply_err(id, -32603, format!("geth unavailable: {e:#}"))),
    }
}

/// Mixed batch: local and cached items answered here; the rest sent to Geth as one batch
/// (ids rewritten to positions, restored on the way back), replies in the original order.
async fn batch(app: &App, reqs: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = vec![Value::Null; reqs.len()];
    // (position, original id, cache key)
    let mut remote: Vec<(usize, Value, Option<String>)> = Vec::new();
    let mut remote_body: Vec<Value> = Vec::new();

    for (i, r) in reqs.iter().enumerate() {
        let id = r.get("id").cloned().unwrap_or(Value::Null);
        let key = match route(r) {
            Route::Local => {
                out[i] = local(app, r).await;
                continue;
            }
            Route::Cached(k) => match app.sh.cache.get(&k) {
                Some(result) => {
                    out[i] = reply_ok(id, result);
                    continue;
                }
                None => Some(k),
            },
            Route::Forward => None,
        };
        let mut fwd = r.clone();
        fwd["id"] = json!(i);
        remote_body.push(fwd);
        remote.push((i, id, key));
    }

    if remote.is_empty() {
        return out;
    }
    match app.geth.forward(&Value::Array(remote_body)).await {
        Ok(Value::Array(replies)) => {
            for mut rep in replies {
                let Some(pos) = rep.get("id").and_then(Value::as_u64).map(|p| p as usize) else { continue };
                let Some((_, orig, key)) = remote.iter().find(|(p, _, _)| *p == pos) else { continue };
                if let Some(k) = key {
                    store_if_cacheable(app, k.clone(), &reqs[pos], &rep);
                }
                rep["id"] = orig.clone();
                out[pos] = rep;
            }
        }
        Ok(other) => {
            for (pos, orig, _) in &remote {
                out[*pos] = reply_err(orig.clone(), -32603, format!("geth: unexpected batch reply: {other}"));
            }
        }
        Err(e) => {
            for (pos, orig, _) in &remote {
                out[*pos] = reply_err(orig.clone(), -32603, format!("geth unavailable: {e:#}"));
            }
        }
    }
    for (pos, orig, _) in &remote {
        if out[*pos].is_null() {
            out[*pos] = reply_err(orig.clone(), -32603, "geth: no reply for this item");
        }
    }
    out
}
