//! Load test (ignored by default). Run:
//!   cargo test --release --test load -- --ignored --nocapture
//! A synthetic Geth serves 10k blocks x 50 txs (500k txs, 5k addresses, ERC-20 logs, withdrawals);
//! we time the backfill and then the latency of the main queries on a busy address.

mod common;

use std::time::{Duration, Instant};

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use common::{call, TRANSFER};
use indexer::config::Config;
use indexer::ingest::Indexer;
use indexer::rpc::Rpc;
use indexer::state::Shared;
use serde_json::{json, Value};

const BLOCKS: u64 = 10_000;
const TXS: u64 = 50;
const ADDRS: u64 = 5_000;

#[derive(Clone)]
struct Syn {
    genesis_ts: u64,
}

fn addr(k: u64) -> String {
    format!("0x11{:038x}", k)
}
fn mix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}
fn bhash(n: u64) -> String {
    format!("0xb1{:062x}", n)
}
fn thash(n: u64, i: u64) -> String {
    format!("0x7a{:030x}{:032x}", n, i)
}
fn parties(n: u64, i: u64) -> (u64, u64) {
    let from = if i == 0 { 0 } else { mix(n * TXS + i) % ADDRS };
    (from, mix(n * TXS + i + 1_000_000_007) % ADDRS)
}

fn block(s: &Syn, n: u64, full: bool) -> Value {
    let txs: Vec<Value> = (0..TXS)
        .map(|i| {
            if !full {
                return json!(thash(n, i));
            }
            let (f, t) = parties(n, i);
            let token_call = i % 5 == 4;
            json!({"hash": thash(n, i), "from": addr(f), "to": if token_call { addr(ADDRS + i % 3) } else { addr(t) },
                   "nonce": format!("0x{:x}", n * TXS + i), "value": format!("0x{:x}", (n + 1) * (i + 1) * 1_000_000_000_000u64),
                   "type": "0x2", "input": if token_call { "0xa9059cbb" } else { "0x" }, "transactionIndex": format!("0x{i:x}")})
        })
        .collect();
    json!({"number": format!("0x{n:x}"), "hash": bhash(n), "parentHash": if n == 0 { format!("0x{}", "0".repeat(64)) } else { bhash(n - 1) },
           "timestamp": format!("0x{:x}", s.genesis_ts + 12 * n), "miner": addr(1), "gasUsed": "0x100000", "gasLimit": "0x1c9c380",
           "baseFeePerGas": format!("0x{:x}", 7 + n % 100), "transactions": txs,
           "withdrawals": (0..4).map(|w| json!({"index": "0x0", "validatorIndex": format!("0x{w:x}"),
                                                "address": addr(mix(n * 4 + w) % ADDRS), "amount": "0x3e8"})).collect::<Vec<_>>()})
}

fn receipts(n: u64) -> Value {
    let pad = |k: u64| format!("0x{}{}", "0".repeat(24), &addr(k)[2..]);
    let mut li = 0;
    Value::Array(
        (0..TXS)
            .map(|i| {
                let (f, t) = parties(n, i);
                let logs = if i % 5 == 4 {
                    li += 1;
                    vec![json!({"address": addr(ADDRS + i % 3), "topics": [TRANSFER, pad(f), pad(t)],
                                "data": format!("0x{:064x}", n * 10 + i), "logIndex": format!("0x{:x}", li - 1)})]
                } else {
                    vec![]
                };
                json!({"transactionHash": thash(n, i), "gasUsed": "0x5208",
                       "effectiveGasPrice": format!("0x{:x}", 1_000_000_000 + mix(n ^ i) % 50_000_000_000),
                       "status": if mix(n + i).is_multiple_of(50) { "0x0" } else { "0x1" }, "contractAddress": null, "logs": logs})
            })
            .collect(),
    )
}

fn handle(s: &Syn, r: &Value) -> Value {
    let p = &r["params"];
    let num = |v: &Value| match v.as_str().unwrap_or("") {
        "latest" | "safe" | "finalized" => Some(BLOCKS - 1),
        x => u64::from_str_radix(x.trim_start_matches("0x"), 16).ok(),
    };
    let result = match r["method"].as_str().unwrap_or("") {
        "eth_chainId" => json!("0x7"),
        "eth_blockNumber" => json!(format!("0x{:x}", BLOCKS - 1)),
        "eth_getBlockByNumber" => num(&p[0]).filter(|n| *n < BLOCKS).map(|n| block(s, n, p[1].as_bool().unwrap_or(false))).unwrap_or(Value::Null),
        "eth_getBlockReceipts" => num(&p[0]).filter(|n| *n < BLOCKS).map(receipts).unwrap_or(Value::Null),
        "eth_call" => return json!({"jsonrpc": "2.0", "id": r["id"], "error": {"code": 3, "message": "revert"}}),
        _ => Value::Null,
    };
    json!({"jsonrpc": "2.0", "id": r["id"], "result": result})
}

async fn serve(State(s): State<Syn>, Json(body): Json<Value>) -> Json<Value> {
    Json(match body {
        Value::Array(rs) => Value::Array(rs.iter().map(|r| handle(&s, r)).collect()),
        one => handle(&s, &one),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn backfill_and_query_latency() {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let syn = Syn { genesis_ts: now - BLOCKS * 12 };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, Router::new().route("/", post(serve)).with_state(syn)).await.unwrap() });

    let db = common::TestDb::new();
    let cfg = Config {
        rpc_url: url.clone(),
        database_url: db.url.clone(),
        database_read_url: db.reader_url.clone(),
        db_reader_role: Some(db.reader_role.clone()),
        ..Config::default()
    };
    let sh = Shared::new(cfg);
    let rpc = Rpc::new(url);
    let mut idx = Indexer::new(sh.clone(), rpc.clone());
    let t0 = Instant::now();
    idx.sync_to_head().await.unwrap();
    let el = t0.elapsed();
    let total_tx = BLOCKS * TXS;
    println!("backfill: {BLOCKS} blocks, {total_tx} txs in {:.1}s -> {:.0} tx/s, {:.0} blocks/s",
             el.as_secs_f64(), total_tx as f64 / el.as_secs_f64(), BLOCKS as f64 / el.as_secs_f64());

    let router = indexer::api::router(sh, rpc);
    let stats = call(&router, "idx_stats", json!([])).await;
    let bytes = stats["db_bytes"].as_f64().unwrap();
    println!("db size: {:.1} MB, {:.0} bytes/tx, {} addresses, {} token transfers",
             bytes / 1e6, bytes / total_tx as f64, stats["addresses"], stats["token_transfers"]);
    assert_eq!(stats["transactions"], total_tx);

    let hot = addr(0); // sender of tx 0 in every block: >= 10k txs
    let mid = addr(77);
    let cases: Vec<(&str, Value)> = vec![
        ("idx_addressActivity (hot, 100)", json!(["idx_addressActivity", [hot, {"limit": 100}]])),
        ("idx_addressActivity (hot, page 50)", json!(["idx_addressActivity", [hot, {"limit": 100, "cursor": "5000:0"}]])),
        ("idx_addressSummary (hot)", json!(["idx_addressSummary", [hot]])),
        ("idx_spent (hot, 7d)", json!(["idx_spent", [hot, {"window_secs": 604800}]])),
        ("idx_spent (hot, 1h)", json!(["idx_spent", [hot, {"window_secs": 3600}]])),
        ("idx_spent (pair, 7d)", json!(["idx_spent", [hot, {"to": mid, "window_secs": 604800}]])),
        ("idx_wouldExceed (hot)", json!(["idx_wouldExceed", [hot, "1000000000000000000000", "1", {"window_secs": 86400}]])),
        ("idx_pairSummary", json!(["idx_pairSummary", [hot, mid]])),
        ("idx_counterparties (hot)", json!(["idx_counterparties", [hot, {"sort": "volume", "limit": 20}]])),
        ("idx_tokenTransfers (hot)", json!(["idx_tokenTransfers", [hot, {"limit": 100}]])),
        ("idx_txCount (hot)", json!(["idx_txCount", [hot]])),
        ("idx_addressDaily (hot)", json!(["idx_addressDaily", [hot, {"days": 7}]])),
        ("idx_tx", json!(["idx_tx", [thash(4321, 7)]])),
        ("idx_blockAtTime", json!(["idx_blockAtTime", [now - 3600]])),
        ("idx_gasPriceStats (100 blocks)", json!(["idx_gasPriceStats", [{"last_n_blocks": 100}]])),
        ("idx_networkDaily (7d)", json!(["idx_networkDaily", [{"days": 7}]])),
        ("idx_topAddresses (2d)", json!(["idx_topAddresses", [{"by": "sent", "days": 2, "limit": 10}]])),
        ("idx_tokenActivity (100)", json!(["idx_tokenActivity", [addr(ADDRS), {"limit": 100}]])),
    ];
    println!("{:<38} {:>10} {:>10}", "query", "p50", "max");
    for (name, c) in cases {
        let (m, p) = (c[0].as_str().unwrap().to_string(), c[1].clone());
        let mut ts: Vec<Duration> = Vec::new();
        for _ in 0..30 {
            let t = Instant::now();
            let _ = call(&router, &m, p.clone()).await;
            ts.push(t.elapsed());
        }
        ts.sort();
        println!("{:<38} {:>8.2}ms {:>8.2}ms", name, ts[15].as_secs_f64() * 1e3, ts[29].as_secs_f64() * 1e3);
    }
}
