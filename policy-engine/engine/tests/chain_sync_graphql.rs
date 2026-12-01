//! tier: integration
//! blocks: PE-CHAIN, PE-HIST
//!
//! D153 end to end below the daemon: the same sync as `chain_sync.rs`, through the GraphQL
//! backend that `POLICY_INDEXER_API=graphql` picks. A GraphQL indexer on loopback answers in
//! the real endpoint's layout (each ETH transfer also listed as an EIP-7708 token transfer,
//! at most two items a page, `pageInfo` cursors), and the history database must end up as
//! the JSON-RPC backend leaves it: each transfer once, every page read, a resync from below
//! the last block.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use policy_engine::daemon::activity::{self, Ask};
use policy_engine::daemon::indexer;
use policy_engine::{storage, store};
use serde_json::{Value, json};

const SAVINGS: &str = "0x1111111111111111111111111111111111111111";
const RAHUL: &str = "0x2222222222222222222222222222222222222222";
const STRANGER: &str = "0x3333333333333333333333333333333333333333";
const NATIVE_LOG: &str = "0xfffffffffffffffffffffffffffffffffffffffe";
const CHAIN: u64 = 39_438_166;
/// The fake indexer's largest page, below the engine's 1000 so the walk must follow cursors.
const PAGE: usize = 2;

fn h(n: u8) -> String {
    format!("0x{}", format!("{n:02x}").repeat(32))
}

/// A `TxActivity` as the GraphQL endpoint sends it, seen from `SAVINGS`.
fn item(n: u8, from: &str, to: &str, wei: u128, block: u64, time: u64) -> Value {
    let a = |x: &str| json!({ "address": x });
    json!({
        "__typename": "TxActivity",
        "direction": if from == SAVINGS { "OUT" } else { "IN" },
        "roles": if from == SAVINGS { ["sender", "token_sender"] } else { ["recipient", "token_recipient"] },
        "transaction": {"hash": h(n), "blockNumber": block, "txIndex": 0, "timestamp": time,
            "nonce": n, "valueWei": wei.to_string(), "type": 2, "gasUsed": 21000,
            "gasPriceWei": "1000007", "priorityFeeWei": "1000000", "feeWei": "21000147000",
            "status": "SUCCESS", "selector": null, "from": a(from), "to": a(to),
            "createdContract": null},
        "transfers": [{"blockNumber": block, "txIndex": 0, "logIndex": 0, "txHash": h(n),
            "timestamp": time, "kind": "ERC20", "amount": wei.to_string(), "nftId": null,
            "mint": false, "burn": false, "token": a(NATIVE_LOG), "from": a(from), "to": a(to)}],
    })
}

/// Serves `syncStatus` and `account.activity` (ascending, `range.fromBlock` and `after`
/// honoured, [`PAGE`] items at most) and records every request body.
fn graphql(items: Arc<Mutex<Vec<Value>>>, bodies: Arc<Mutex<Vec<Value>>>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/graphql/", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut len = 0;
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let req: Value = serde_json::from_slice(&body).unwrap();
            bodies.lock().unwrap().push(req.clone());
            let (q, v) = (req["query"].as_str().unwrap(), &req["variables"]);
            let out = if q.contains("activity(") {
                assert_eq!(v["order"], "ASC");
                assert_eq!(v["kinds"], json!(["TX", "TOKEN"]));
                let from = v["range"]["fromBlock"].as_u64().unwrap_or(0);
                let after = (v["after"].as_str())
                    .map(|c| c.split(':').next().unwrap().parse::<u64>().unwrap());
                let first = v["first"].as_u64().unwrap() as usize;
                let block = |i: &Value| i["transaction"]["blockNumber"].as_u64().unwrap();
                let mut list: Vec<Value> = (items.lock().unwrap().iter())
                    .filter(|i| block(i) >= from && after.is_none_or(|a| block(i) > a))
                    .cloned()
                    .collect();
                list.sort_by_key(block);
                let more = list.len() > first.min(PAGE);
                list.truncate(first.min(PAGE));
                let cursor = list.last().map(|i| format!("{}:0", block(i)));
                json!({"data": {"account": {"activity": {"items": list,
                    "pageInfo": {"nextCursor": cursor, "hasNextPage": more}}}}})
            } else if q.contains("syncStatus") {
                json!({"data": {"syncStatus": {"chainId": CHAIN, "indexedBlock": 200,
                    "nodeHead": 200, "safeBlock": 180, "finalizedBlock": 150,
                    "blocksBehind": 0, "backfillDone": true, "secondsSinceLastBlock": 3,
                    "lastReorg": null}}})
            } else {
                json!({"data": null, "errors": [{"message": "unexpected query"}]})
            }
            .to_string();
            write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                out.len()
            )
            .unwrap();
        }
    });
    url
}

#[test]
fn the_graphql_backend_syncs_like_the_json_rpc_one() {
    let dir = std::env::temp_dir().join(format!("pe-chain-sync-gql-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (store_path, db) = (dir.join("store.json"), dir.join("history.db"));
    std::fs::write(
        &store_path,
        json!({
            "payers": [{"name": "savings", "address": SAVINGS, "account": "savings"}],
            "payees": [{"name": "rahul", "address": RAHUL}],
            "pipelineReads": true,
        })
        .to_string(),
    )
    .unwrap();
    let now = store::now();
    let items = Arc::new(Mutex::new(vec![
        item(1, RAHUL, SAVINGS, 100_000_000_000_000_000, 100, now - 400),
        item(
            2,
            STRANGER,
            SAVINGS,
            250_000_000_000_000_000,
            110,
            now - 300,
        ),
        item(3, SAVINGS, RAHUL, 10_000_000_000_000_000, 120, now - 200),
        item(
            4,
            SAVINGS,
            STRANGER,
            500_000_000_000_000_000,
            130,
            now - 100,
        ),
        item(5, RAHUL, SAVINGS, 7_000_000_000_000_000, 140, now - 50),
    ]));
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let url = graphql(items.clone(), bodies.clone());
    // SAFETY: this test binary has one test, so nothing else reads the environment meanwhile.
    unsafe {
        std::env::set_var("POLICY_INDEXER_API", "graphql");
        std::env::set_var("POLICY_INDEXER_GRAPHQL_URL", &url);
        // A JSON-RPC URL that would fail if it were ever used.
        std::env::set_var("POLICY_INDEXER_URL", "http://127.0.0.1:9/");
        for k in ["CF_ID", "CF_SECRET", "CF_CLIENT_ID", "CF_CLIENT_SECRET"] {
            std::env::remove_var(k);
        }
    }
    let ix = indexer::connect().expect("a loopback GraphQL indexer needs no token");
    let net = policy_engine::types::Network {
        name: "ephemery",
        chain_id: CHAIN,
        rpc_url: String::new(),
    };
    let data = store::load(&store_path).unwrap();

    let v = activity::answer(
        &*ix,
        &net,
        &data,
        &db,
        &Ask {
            wallets: vec![],
            direction: "all".into(),
            counterparty: None,
            unsynced: false,
            since: None,
            limit: 0,
        },
    )
    .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    // Every page read, each transfer once (the EIP-7708 log merged into its transaction).
    let hashes: Vec<&str> = (v["rows"].as_array().unwrap().iter())
        .map(|r| r["tx_hash"].as_str().unwrap())
        .collect();
    assert_eq!(hashes, [h(5), h(4), h(3), h(2), h(1)], "{v:#}");
    let rows = v["rows"].as_array().unwrap();
    assert_eq!(
        rows[4]["summary"],
        "Received 0.1 ETH from rahul into savings. Not in the engine's history."
    );
    assert!(rows.iter().all(|r| r["asset"] == "ETH"), "{v:#}");
    // syncStatus, then three pages of at most two.
    let pages = |b: &[Value]| {
        b.iter()
            .filter(|r| r["query"].as_str().unwrap().contains("activity("))
            .count()
    };
    assert_eq!(pages(&bodies.lock().unwrap()), 3);
    assert!(
        (bodies.lock().unwrap().iter())
            .all(|b| b["query"].is_string() && b.get("method").is_none())
    );

    // A later sync resumes 64 blocks below the last block reached and stores nothing twice.
    items.lock().unwrap().push(item(
        6,
        STRANGER,
        SAVINGS,
        1_000_000_000_000_000,
        150,
        now - 10,
    ));
    let s = activity::sync(
        &*ix,
        &net,
        &data,
        &[("savings".into(), SAVINGS.parse().unwrap())],
        &db,
        false,
    )
    .unwrap();
    assert_eq!(s.wallets[0]["from_block"], 140 - 64);
    assert_eq!(s.status["indexed_block"], 200);
    let n = storage::Reader::open(&db)
        .unwrap()
        .chain_transfers(&storage::ChainFilter {
            chain_id: CHAIN,
            limit: 100,
            ..Default::default()
        })
        .unwrap()
        .len();
    assert_eq!(n, 6);

    let _ = std::fs::remove_dir_all(&dir);
}
