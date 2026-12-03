//! tier: integration
//! blocks: PE-CHAIN, PE-HIST
//!
//! D147 end to end below the daemon: a JSON-RPC indexer on loopback (the real `curl` client
//! talks to it through `POLICY_INDEXER_URL`, no token, as on the indexer's own host), a real
//! history database, and the answers `activity`, `history` (`query log`) and `insight`
//! (`query sql`) give from it. The daemon calls the same `activity::sync` before a read.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};

use alloy_primitives::U256;
use engine_proto::Query;
use policy_engine::daemon::activity::{self, Ask};
use policy_engine::daemon::indexer::Indexer;
use policy_engine::{query, storage, store};
use serde_json::{Value, json};

const SAVINGS: &str = "0x1111111111111111111111111111111111111111";
const RAHUL: &str = "0x2222222222222222222222222222222222222222";
const STRANGER: &str = "0x3333333333333333333333333333333333333333";
const CHAIN: u64 = 39_438_165;

fn h(n: u8) -> String {
    format!("0x{}", format!("{n:02x}").repeat(32))
}

/// Serves `idx_syncStatus` and `idx_addressActivity` (from `items`, `from_block` honoured) and
/// records every method called.
fn indexer(items: Arc<Mutex<Vec<Value>>>, calls: Arc<Mutex<Vec<String>>>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", l.local_addr().unwrap());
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
            let method = req["method"].as_str().unwrap().to_string();
            calls.lock().unwrap().push(method.clone());
            let result = match method.as_str() {
                "idx_syncStatus" => json!({"indexed_block": 200, "node_head": 200,
                    "blocks_behind": 0, "finalized_block": 150, "chain_id": CHAIN}),
                "idx_addressActivity" => {
                    let from = req["params"][1]["from_block"].as_u64().unwrap_or(0);
                    let list: Vec<Value> = (items.lock().unwrap().iter())
                        .filter(|i| i["block_number"].as_u64().unwrap() >= from)
                        .cloned()
                        .collect();
                    json!({"items": list, "next_cursor": null})
                }
                _ => Value::Null,
            };
            let out = json!({"jsonrpc": "2.0", "id": req["id"], "result": result}).to_string();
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

fn item(n: u8, from: &str, to: &str, wei: u128, block: u64, time: u64) -> Value {
    json!({"tx_hash": h(n), "from": from, "to": to, "value": format!("{wei}"),
           "block_number": block, "timestamp": time, "kind": "tx"})
}

fn write_store(dir: &Path) {
    std::fs::write(
        dir.join("store.json"),
        json!({
            "payers": [{"name": "savings", "address": SAVINGS, "account": "savings"}],
            "payees": [{"name": "rahul", "address": RAHUL}],
            "pipelineReads": true,
        })
        .to_string(),
    )
    .unwrap();
}

/// A payment the engine sent itself, with hash `h(n)`, so the chain copy must not repeat it.
fn engine_payment(db: &Path, n: u8, at: u64) {
    let mut w = storage::Writer::open(db).unwrap();
    let id = w
        .reserve(&storage::NewTx {
            run_id: "run-1",
            input_filename: None,
            input_filetype: None,
            chain_id: CHAIN,
            network_name: "ephemery",
            payer_wallet_name: "savings",
            payer_address: SAVINGS.parse().unwrap(),
            payee_address: RAHUL.parse().unwrap(),
            payee_name: Some("rahul"),
            payee_name_source: Some("saved_payee"),
            counterparty_type: None,
            memo: None,
            amount_wei: U256::from(10_000_000_000_000_000u64),
            amount_gwei: Some(10_000_000),
            occurred_at: at,
            overridden: false,
            breaches: &[],
            tx_cap_wei: None,
            weekly_cap_wei: None,
            week_total_before_wei: U256::ZERO,
            policy_version: "cedar-1",
            token: None,
            approver: None,
            tags: &[],
        })
        .unwrap();
    w.record_hash(&id, &h(n)).unwrap();
    w.settle(
        &id,
        &policy_engine::types::Receipt {
            raw: None,
            tx_hash: h(n),
            block: 120,
            gas_used: 21_000,
            gas_price_wei: None,
            success: true,
        },
        None,
        None,
    )
    .unwrap();
}

#[test]
fn received_and_outside_transfers_are_stored_and_shown_with_history() {
    let dir = std::env::temp_dir().join(format!("pe-chain-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (store_path, db) = (dir.join("store.json"), dir.join("history.db"));
    write_store(&dir);
    let now = store::now();
    // 1: rahul paid savings 0.1 (received). 2: a stranger paid 0.25 (received).
    // 3: savings paid rahul 0.01 through the engine (also in `transactions`).
    // 4: savings paid the stranger 0.5 from another app (only on chain).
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
    ]));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let url = indexer(items.clone(), calls.clone());
    // SAFETY: this test binary has one test, so nothing else reads the environment meanwhile.
    unsafe {
        std::env::set_var("POLICY_INDEXER_URL", &url);
        for k in ["CF_ID", "CF_SECRET", "CF_CLIENT_ID", "CF_CLIENT_SECRET"] {
            std::env::remove_var(k);
        }
    }
    engine_payment(&db, 3, now - 200);

    let ix = Indexer::from_env().expect("a loopback indexer needs no token");
    let net = policy_engine::types::Network {
        name: "ephemery",
        chain_id: CHAIN,
        rpc_url: String::new(),
    };
    let data = store::load(&store_path).unwrap();

    // `activity` with `unsynced`: only what the engine didn't send.
    let v = activity::answer(
        &ix,
        &net,
        &data,
        &db,
        &Ask {
            wallets: vec![],
            direction: "all".into(),
            counterparty: None,
            unsynced: true,
            since: None,
            limit: 0,
        },
    )
    .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    let hashes: Vec<&str> = (v["rows"].as_array().unwrap().iter())
        .map(|r| r["tx_hash"].as_str().unwrap())
        .collect();
    assert_eq!(hashes, [h(4), h(2), h(1)], "{v:#}");
    assert_eq!(v["unsynced"], 3);
    assert_eq!(
        v["rows"][2]["summary"],
        "Received 0.1 ETH from rahul into savings. Not in the engine's history."
    );

    // "my last 5 transactions": the engine's payment once, the chain's three others, newest
    // first, as history rows.
    let log = query::answer(
        &Query::Log {
            since: None,
            until: None,
            month: None,
            tags: vec![],
            payee: None,
            status: None,
            limit: 5,
            format: engine_proto::LogFormat::Rows,
            direction: None,
        },
        &store_path,
        &db,
        CHAIN,
    )
    .unwrap();
    let rows = log.as_array().unwrap();
    let seen: Vec<(&str, &str)> = rows
        .iter()
        .map(|r| (r["txHash"].as_str().unwrap(), r["source"].as_str().unwrap()))
        .collect();
    assert_eq!(
        seen,
        [
            (h(4).as_str(), "chain"),
            (h(3).as_str(), "engine"),
            (h(2).as_str(), "chain"),
            (h(1).as_str(), "chain"),
        ],
        "{log:#}"
    );
    assert_eq!(
        rows[3]["summary"],
        "Received 0.1 ETH from rahul into savings. Seen on chain by the indexer."
    );
    assert_eq!(rows[3]["direction"], "in");
    assert_eq!(rows[3]["payeeName"], "savings");
    assert_eq!(rows[3]["counterpartyName"], "rahul");
    assert_eq!(rows[0]["amountDisplay"], "0.5 ETH");

    // `history` narrowed to rahul: his payment in, and the engine's payment to him.
    let only_rahul = query::answer(
        &Query::Log {
            since: None,
            until: None,
            month: None,
            tags: vec![],
            payee: Some("rahul".into()),
            status: None,
            limit: 0,
            format: engine_proto::LogFormat::Rows,
            direction: None,
        },
        &store_path,
        &db,
        CHAIN,
    )
    .unwrap();
    let rahul: Vec<&str> = (only_rahul.as_array().unwrap().iter())
        .map(|r| r["txHash"].as_str().unwrap())
        .collect();
    assert_eq!(rahul, [h(3), h(1)], "{only_rahul:#}");

    // `insight`: received ETH is one SELECT over chain_transfers.
    let sum = query::answer(
        &Query::Sql {
            sql: "SELECT SUM(amount_gwei) AS received_gwei FROM chain_transfers WHERE direction = 'in'"
                .into(),
        },
        &store_path,
        &db,
        CHAIN,
    )
    .unwrap();
    assert_eq!(sum["rows"][0][0], 350_000_000, "{sum:#}");

    // "how much did I spend": the wallet's 0.01 to rahul and the other app's 0.5 to the
    // stranger, the first counted once although the chain has it too.
    let sql = |q: &str| {
        query::answer(&Query::Sql { sql: q.into() }, &store_path, &db, CHAIN)
            .unwrap_or_else(|e| panic!("{e:#}: {q}"))
    };
    let spent = sql(
        "SELECT coalesce(sum(amount_gwei), 0) AS spent_gwei FROM all_transfers \
         WHERE direction = 'out' AND asset = 'ETH' AND status IN ('sent','confirmed')",
    );
    assert_eq!(spent["rows"][0][0], 510_000_000, "{spent:#}");
    // "how many transactions": four, not five.
    let count = sql("SELECT count(*) FROM all_transfers WHERE status IN ('sent','confirmed')");
    assert_eq!(count["rows"][0][0], 4, "{count:#}");
    // "how much did I send to rahul": the saved name is on chain rows too.
    let to_rahul = sql("SELECT coalesce(sum(amount_gwei), 0) FROM all_transfers \
         WHERE direction = 'out' AND counterparty_name = 'rahul'");
    assert_eq!(to_rahul["rows"][0][0], 10_000_000, "{to_rahul:#}");
    let from_rahul = sql("SELECT coalesce(sum(amount_gwei), 0) FROM all_transfers \
         WHERE direction = 'in' AND counterparty_name = 'rahul'");
    assert_eq!(from_rahul["rows"][0][0], 100_000_000, "{from_rahul:#}");

    // A new transfer arrives; the next sync asks only from block 130 - 64 on and adds it.
    items.lock().unwrap().push(item(
        5,
        RAHUL,
        SAVINGS,
        7_000_000_000_000_000,
        140,
        now - 10,
    ));
    let s = activity::sync(
        &ix,
        &net,
        &data,
        &[("savings".into(), SAVINGS.parse().unwrap())],
        &db,
        false,
    )
    .unwrap();
    assert_eq!(s.wallets[0]["from_block"], 66);
    let n = storage::Reader::open(&db)
        .unwrap()
        .chain_transfers(&storage::ChainFilter {
            chain_id: CHAIN,
            limit: 100,
            ..Default::default()
        })
        .unwrap()
        .len();
    assert_eq!(n, 5);
    assert!(calls.lock().unwrap().iter().all(|m| m.starts_with("idx_")));

    let _ = std::fs::remove_dir_all(&dir);
}
