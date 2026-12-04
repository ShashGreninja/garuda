//! Mock Geth: serves a synthetic chain over JSON-RPC (single + batch), counts calls.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use alloy_primitives::U256;
use axum::body::Body;
use axum::extract::State;
use axum::http::Request;
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

pub const TRANSFER: &str = "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";

pub fn a(b: u8) -> [u8; 20] {
    [b; 20]
}
pub fn hx(b: &[u8]) -> String {
    format!("0x{}", alloy_primitives::hex::encode(b))
}
pub fn ah(b: u8) -> String {
    hx(&a(b))
}
pub fn eth(n: u64) -> U256 {
    U256::from(n) * U256::from(10u64).pow(U256::from(18u64))
}
pub fn gwei(n: u64) -> U256 {
    U256::from(n) * U256::from(1_000_000_000u64)
}

#[derive(Clone)]
pub enum Log {
    Erc20 { token: u8, from: [u8; 20], to: [u8; 20], amount: u64 },
    Erc721 { token: u8, from: u8, to: u8, id: u64 },
}

#[derive(Clone)]
pub struct Tx {
    pub from: u8,
    pub to: Option<u8>,
    pub value: U256,
    pub nonce: u64,
    pub ok: bool,
    pub created: Option<u8>,
    pub gas_used: u64,
    pub gas_price: u128,
    pub input: String,
    pub logs: Vec<Log>,
}

pub fn tx(from: u8, to: u8, value: U256, nonce: u64) -> Tx {
    Tx { from, to: Some(to), value, nonce, ok: true, created: None, gas_used: 21_000, gas_price: 1_000_000_000, input: "0x".into(), logs: vec![] }
}

#[derive(Clone, Default)]
pub struct Block {
    pub txs: Vec<Tx>,
    /// (validator, address byte, gwei)
    pub withdrawals: Vec<(u64, u8, u64)>,
}

#[derive(Clone)]
pub struct Chain {
    pub chain_id: u64,
    pub genesis_ts: u64,
    /// salt per block number, so a reorged block gets a different hash
    pub salts: Vec<u8>,
    pub blocks: Vec<Block>,
    pub finalized: Option<u64>,
}

impl Chain {
    pub fn head(&self) -> u64 {
        self.blocks.len() as u64 - 1
    }

    pub fn block_hash(&self, n: u64) -> [u8; 32] {
        let mut h = [0u8; 32];
        h[0] = 0xb1;
        h[1] = self.salts[n as usize];
        h[2..10].copy_from_slice(&n.to_be_bytes());
        h[10..18].copy_from_slice(&self.chain_id.to_be_bytes());
        h
    }

    pub fn tx_hash(&self, n: u64, i: usize) -> [u8; 32] {
        let mut h = self.block_hash(n);
        h[0] = 0x7a;
        h[20..24].copy_from_slice(&(i as u32).to_be_bytes());
        h
    }

    pub fn ts(&self, n: u64) -> u64 {
        self.genesis_ts + 12 * n
    }

    fn block_json(&self, n: u64, full: bool) -> Value {
        let b = &self.blocks[n as usize];
        let txs: Vec<Value> = b
            .txs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                if !full {
                    return json!(hx(&self.tx_hash(n, i)));
                }
                json!({
                    "hash": hx(&self.tx_hash(n, i)), "from": ah(t.from), "to": t.to.map(ah),
                    "nonce": format!("0x{:x}", t.nonce), "value": format!("0x{:x}", t.value),
                    "type": "0x2", "input": t.input, "transactionIndex": format!("0x{i:x}"),
                    "gasPrice": format!("0x{:x}", t.gas_price), "blockNumber": format!("0x{n:x}"),
                })
            })
            .collect();
        let gas: u64 = b.txs.iter().map(|t| t.gas_used).sum();
        json!({
            "number": format!("0x{n:x}"), "hash": hx(&self.block_hash(n)),
            "parentHash": if n == 0 { hx(&[0u8; 32]) } else { hx(&self.block_hash(n - 1)) },
            "timestamp": format!("0x{:x}", self.ts(n)), "miner": ah(0xee),
            "gasUsed": format!("0x{gas:x}"), "gasLimit": "0x1c9c380", "baseFeePerGas": "0x7",
            "transactions": txs,
            "withdrawals": b.withdrawals.iter().enumerate().map(|(i, (v, addr, g))| json!({
                "index": format!("0x{i:x}"), "validatorIndex": format!("0x{v:x}"), "address": ah(*addr), "amount": format!("0x{g:x}"),
            })).collect::<Vec<_>>(),
        })
    }

    fn receipts_json(&self, n: u64) -> Value {
        let b = &self.blocks[n as usize];
        let mut log_index = 0u64;
        let rs: Vec<Value> = b
            .txs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let logs: Vec<Value> = t
                    .logs
                    .iter()
                    .map(|l| {
                        let li = log_index;
                        log_index += 1;
                        let pad = |x: &[u8; 20]| format!("0x{}{}", "0".repeat(24), alloy_primitives::hex::encode(x));
                        match l {
                            Log::Erc20 { token, from, to, amount } => json!({
                                "address": ah(*token), "topics": [TRANSFER, pad(from), pad(to)],
                                "data": format!("0x{:064x}", amount), "logIndex": format!("0x{li:x}"), "removed": false,
                            }),
                            Log::Erc721 { token, from, to, id } => json!({
                                "address": ah(*token), "topics": [TRANSFER, pad(&a(*from)), pad(&a(*to)), format!("0x{id:064x}")],
                                "data": "0x", "logIndex": format!("0x{li:x}"), "removed": false,
                            }),
                        }
                    })
                    .collect();
                json!({
                    "transactionHash": hx(&self.tx_hash(n, i)), "blockNumber": format!("0x{n:x}"),
                    "gasUsed": format!("0x{:x}", t.gas_used), "effectiveGasPrice": format!("0x{:x}", t.gas_price),
                    "status": if t.ok { "0x1" } else { "0x0" }, "contractAddress": t.created.map(ah), "logs": logs,
                })
            })
            .collect();
        Value::Array(rs)
    }

    fn find_tx(&self, hash: &str) -> Option<(u64, usize)> {
        for n in 0..=self.head() {
            for i in 0..self.blocks[n as usize].txs.len() {
                if hx(&self.tx_hash(n, i)) == hash.to_ascii_lowercase() {
                    return Some((n, i));
                }
            }
        }
        None
    }
}

#[derive(Clone)]
pub struct Mock {
    pub chain: Arc<Mutex<Chain>>,
    pub calls: Arc<Mutex<HashMap<String, usize>>>,
    pub url: String,
}

impl Mock {
    pub fn set(&self, c: Chain) {
        *self.chain.lock().unwrap() = c;
    }
    pub fn calls(&self, m: &str) -> usize {
        *self.calls.lock().unwrap().get(m).unwrap_or(&0)
    }
}

fn abi_string(s: &str) -> String {
    let mut out = format!("{:064x}{:064x}", 32, s.len());
    let mut data = alloy_primitives::hex::encode(s.as_bytes());
    while !data.len().is_multiple_of(64) {
        data.push('0');
    }
    out.push_str(&data);
    format!("0x{out}")
}

fn handle(mock: &Mock, req: &Value) -> Value {
    let id = req["id"].clone();
    let method = req["method"].as_str().unwrap_or("").to_string();
    *mock.calls.lock().unwrap().entry(method.clone()).or_default() += 1;
    let c = mock.chain.lock().unwrap();
    let p = &req["params"];
    let num = |v: &Value| -> Option<u64> {
        match v.as_str()? {
            "latest" => Some(c.head()),
            "safe" => Some(c.head().saturating_sub(2)),
            "finalized" => Some(c.finalized.unwrap_or(c.head())),
            s => u64::from_str_radix(s.trim_start_matches("0x"), 16).ok(),
        }
    };
    let result = match method.as_str() {
        "eth_chainId" => json!(format!("0x{:x}", c.chain_id)),
        "eth_blockNumber" => json!(format!("0x{:x}", c.head())),
        "eth_getBlockByNumber" => match num(&p[0]) {
            Some(n) if n <= c.head() => c.block_json(n, p[1].as_bool().unwrap_or(false)),
            _ => Value::Null,
        },
        "eth_getBlockReceipts" => match num(&p[0]) {
            Some(n) if n <= c.head() => c.receipts_json(n),
            _ => Value::Null,
        },
        "eth_getTransactionByHash" => match c.find_tx(p[0].as_str().unwrap_or("")) {
            Some((n, i)) => json!({"hash": hx(&c.tx_hash(n, i)), "blockNumber": format!("0x{n:x}"), "transactionIndex": format!("0x{i:x}")}),
            None => Value::Null,
        },
        "eth_getBalance" => json!("0x1234"),
        "eth_call" => {
            let to = p[0]["to"].as_str().unwrap_or("").to_ascii_lowercase();
            let data = p[0]["data"].as_str().unwrap_or("");
            if to != ah(0x70) {
                return json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": "execution reverted"}});
            }
            match data {
                "0x06fdde03" => json!(abi_string("Test USD")),
                "0x95d89b41" => json!(abi_string("TUSD")),
                "0x313ce567" => json!(format!("0x{:064x}", 6)),
                _ => json!("0x"),
            }
        }
        _ => return json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "method not found"}}),
    };
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

async fn serve(State(mock): State<Mock>, Json(body): Json<Value>) -> Json<Value> {
    Json(match body {
        Value::Array(reqs) => Value::Array(reqs.iter().map(|r| handle(&mock, r)).collect()),
        single => handle(&mock, &single),
    })
}

pub async fn start_mock(chain: Chain) -> Mock {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mock = Mock { chain: Arc::new(Mutex::new(chain)), calls: Arc::new(Mutex::new(HashMap::new())), url };
    let app = Router::new().route("/", post(serve)).with_state(mock.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    mock
}

/// POST a JSON body to the indexer router, return the JSON reply.
pub async fn post_json(router: &Router, body: Value) -> Value {
    let req = Request::post("/").header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

pub async fn get_json(router: &Router, path: &str) -> (u16, Value) {
    let req = Request::get(path).body(Body::empty()).unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let code = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (code, serde_json::from_slice(&bytes).unwrap())
}

/// Call a method; panic with the error if it fails.
pub async fn call(router: &Router, method: &str, params: Value) -> Value {
    let r = post_json(router, json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).await;
    if let Some(e) = r.get("error") {
        panic!("{method} failed: {e}");
    }
    r["result"].clone()
}

pub fn start_of_yesterday() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    (now / 86_400 - 1) * 86_400
}

/// A throwaway Postgres database (and read-only role) for one test, dropped at the end.
///
/// Needs `TEST_DATABASE_URL`, a superuser connection to an existing database, e.g.
/// `postgres://postgres@127.0.0.1:55432/postgres` for
/// `docker run -d -e POSTGRES_HOST_AUTH_METHOD=trust -p 127.0.0.1:55432:5432 postgres:17-alpine`.
pub struct TestDb {
    admin: String,
    pub name: String,
    pub url: String,
    pub reader_role: String,
    pub reader_url: String,
}

fn admin_url() -> String {
    std::env::var("TEST_DATABASE_URL").expect(
        "set TEST_DATABASE_URL to a Postgres superuser URL, e.g. postgres://postgres@127.0.0.1:55432/postgres",
    )
}

/// Run blocking Postgres calls off the async runtime (the sync client can't run inside it).
pub fn off_runtime<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::spawn(f).join().unwrap()
}

fn user_url(url: &str, user: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap();
    let host = rest.rsplit_once('@').map(|x| x.1).unwrap_or(rest);
    format!("{scheme}://{user}@{host}")
}

impl TestDb {
    pub fn new() -> TestDb {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
        let name = format!("idx_test_{}_{k}_{nanos}", std::process::id());
        let admin = admin_url();
        let url = indexer::db::with_database(&admin, &name).unwrap();
        let reader_role = format!("{name}_r");
        let reader_url = user_url(&url, &reader_role);
        let (a, n) = (admin.clone(), name.clone());
        off_runtime(move || {
            let mut c = postgres::Client::connect(&a, postgres::NoTls).unwrap();
            c.batch_execute(&format!("CREATE DATABASE {n}")).unwrap();
        });
        TestDb { admin, name, url, reader_role, reader_url }
    }

    /// Superuser connection to this test's database.
    pub fn connect(&self) -> postgres::Client {
        postgres::Client::connect(&self.url, postgres::NoTls).unwrap()
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        let (a, n, r) = (self.admin.clone(), self.name.clone(), self.reader_role.clone());
        off_runtime(move || {
            if let Ok(mut c) = postgres::Client::connect(&a, postgres::NoTls) {
                let _ = c.batch_execute(&format!("DROP DATABASE IF EXISTS {n} WITH (FORCE); DROP ROLE IF EXISTS {r}"));
            }
        });
    }
}
