//! End-to-end: mock Geth → ingest → JSON-RPC API. Covers all 30 idx_* methods, reorg rollback,
//! network reset, Geth forwarding (single + mixed batch) and the response cache.

mod common;

use std::sync::Arc;

use alloy_primitives::U256;
use common::*;
use indexer::config::Config;
use indexer::ingest::Indexer;
use indexer::rpc::Rpc;
use indexer::state::Shared;
use serde_json::{json, Value};

const A: u8 = 0xaa;
const B: u8 = 0xbb;
const C: u8 = 0xcc;
const V: u8 = 0xdd;
const E: u8 = 0xe1;
const F: u8 = 0xf1;
const TOKEN: u8 = 0x70;
const NFT: u8 = 0x71;
const CONTRACT: u8 = 0xc0;
const SEL_TRANSFER: &str = "0xa9059cbb";

fn huge() -> U256 {
    U256::from(10u64).pow(U256::from(30u64))
}

/// Shared history (blocks 0..=14) plus chain-specific blocks 15..
fn base_blocks() -> Vec<Block> {
    let mut b = vec![Block::default(); 15];
    b[1].txs = vec![tx(A, B, eth(1), 0), tx(A, C, eth(2), 1)];
    let mut failed = tx(A, B, eth(5), 2);
    failed.ok = false;
    b[2].txs = vec![tx(B, A, eth(1) / U256::from(2u64), 0), failed];
    let mut create = tx(A, 0, U256::ZERO, 3);
    create.to = None;
    create.created = Some(CONTRACT);
    create.gas_used = 100_000;
    create.input = "0x60806040".into();
    b[3].txs = vec![create];
    let mut erc20 = tx(A, TOKEN, U256::ZERO, 4);
    erc20.input = format!("{SEL_TRANSFER}{}", "0".repeat(128));
    erc20.logs = vec![Log::Erc20 { token: TOKEN, from: a(A), to: a(B), amount: 1000 }];
    b[4].txs = vec![erc20];
    let mut mint = tx(C, TOKEN, U256::ZERO, 0);
    mint.input = "0x40c10f19".into();
    mint.logs = vec![Log::Erc20 { token: TOKEN, from: [0u8; 20], to: a(A), amount: 5000 }];
    b[5].txs = vec![mint];
    let mut nft = tx(A, NFT, U256::ZERO, 5);
    nft.input = "0x23b872dd".into();
    nft.logs = vec![Log::Erc721 { token: NFT, from: A, to: B, id: 7 }];
    b[6].txs = vec![nft];
    b[7].txs = vec![tx(C, B, huge(), 1)];
    b[8].withdrawals = vec![(11, V, 1_000_000)];
    b[9].withdrawals = vec![(12, V, 500_000)];
    b[11].txs = vec![tx(A, B, eth(3), 6)];
    let mut pricey = tx(A, B, eth(4), 7);
    pricey.gas_price = 100_000_000_000;
    b[12].txs = vec![pricey];
    b
}

/// Chain X: blocks 0..=20.
fn chain_x() -> Chain {
    let mut blocks = base_blocks();
    blocks.resize(21, Block::default());
    blocks[15].txs = vec![tx(B, C, eth(1), 1)];
    let mut t = tx(A, TOKEN, U256::ZERO, 8);
    t.logs = vec![Log::Erc20 { token: TOKEN, from: a(A), to: a(C), amount: 5 }];
    blocks[16].txs = vec![t];
    blocks[17].txs = vec![tx(F, A, eth(2), 0)];
    blocks[18].withdrawals = vec![(13, F, 42)];
    let mut n = tx(A, NFT, U256::ZERO, 9);
    n.logs = vec![Log::Erc721 { token: NFT, from: A, to: C, id: 8 }];
    blocks[19].txs = vec![n];
    Chain { chain_id: 1, genesis_ts: start_of_yesterday() + 86_280, salts: vec![1; 21], blocks, finalized: None }
}

/// Chain Y: same 0..=14, different 15..=len-1.
fn chain_y(len: usize) -> Chain {
    let mut blocks = base_blocks();
    blocks.resize(23, Block::default());
    blocks[16].txs = vec![tx(A, C, eth(9), 8)];
    blocks[17].txs = vec![tx(E, A, eth(1), 0)];
    let mut t = tx(B, TOKEN, U256::ZERO, 1);
    t.logs = vec![Log::Erc20 { token: TOKEN, from: a(B), to: a(E), amount: 10 }];
    blocks[18].txs = vec![t];
    blocks[19].withdrawals = vec![(14, E, 7)];
    blocks[21].txs = vec![tx(C, E, eth(1), 2)];
    blocks.truncate(len);
    let mut salts = vec![1u8; 15];
    salts.resize(len, 2);
    Chain { chain_id: 1, genesis_ts: start_of_yesterday() + 86_280, salts, blocks, finalized: None }
}

struct Ctx {
    db: TestDb,
    idx: Indexer,
    sh: Arc<Shared>,
    router: axum::Router,
}

fn ctx(mock: &Mock) -> Ctx {
    let db = TestDb::new();
    let cfg = Config {
        rpc_url: mock.url.clone(),
        database_url: db.url.clone(),
        database_read_url: db.reader_url.clone(), // the API reads as the read-only role
        db_reader_role: Some(db.reader_role.clone()),
        chunk_blocks: 3, // several chunks, exercises concurrent fetch
        fetch_concurrency: 3,
        reset_check_every: 1,
        ..Config::default()
    };
    let sh = Shared::new(cfg);
    let rpc = Rpc::new(mock.url.clone());
    Ctx {
        db,
        idx: Indexer::new(sh.clone(), rpc.clone()),
        router: indexer::api::router(sh.clone(), rpc),
        sh,
    }
}

fn s(v: U256) -> Value {
    json!(v.to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn all_methods() {
    let mock = start_mock(chain_x()).await;
    let mut cx = ctx(&mock);
    cx.idx.sync_to_head().await.unwrap();
    let r = &cx.router;
    let fee = |gas: u64, price: u64| U256::from(gas) * U256::from(price);
    let one_gwei = 1_000_000_000u64;

    // --- operations
    let st = call(r, "idx_syncStatus", json!([])).await;
    assert_eq!(st["indexed_block"], 20);
    assert_eq!(st["node_head"], 20);
    assert_eq!(st["blocks_behind"], 0);
    assert_eq!(st["chain_id"], 1);
    let stats = call(r, "idx_stats", json!([])).await;
    assert_eq!(stats["blocks"], 21);
    assert_eq!(stats["transactions"], 15);
    assert_eq!(stats["token_transfers"], 5);
    assert_eq!(stats["tokens"], 2);
    assert_eq!(stats["withdrawals"], 3);

    // --- address
    let sum = call(r, "idx_addressSummary", json!([ah(A)])).await;
    assert_eq!(sum["tx_out"], 9); // b1 x2, b3, b4, b6, b11, b12, b16, b19
    assert_eq!(sum["tx_failed"], 1);
    assert_eq!(sum["tx_in"], 2); // b2 from B, b17 from F
    assert_eq!(sum["wei_out"], s(eth(10)));
    assert_eq!(sum["wei_in"], s(eth(2) + eth(1) / U256::from(2u64)));
    let a_fees = fee(21_000, one_gwei) * U256::from(8u64) + fee(100_000, one_gwei) + fee(21_000, 100 * one_gwei);
    assert_eq!(sum["fees_paid_wei"], s(a_fees));
    assert_eq!(sum["next_nonce"], 10);
    assert_eq!(sum["counterparties_out"], 4);
    assert_eq!(sum["counterparties_in"], 2);
    assert_eq!(sum["token_transfers_out"], 4);
    assert_eq!(sum["token_transfers_in"], 1);
    assert_eq!(sum["first_seen"]["block"], 1);
    assert_eq!(sum["is_contract"], false);
    assert_eq!(call(r, "idx_addressSummary", json!([ah(CONTRACT)])).await["is_contract"], true);
    assert_eq!(call(r, "idx_addressSummary", json!([ah(0x01)])).await, Value::Null);

    // activity: pages of 4, newest first, no duplicates
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut o = json!({"limit": 4});
        if let Some(c) = &cursor {
            o["cursor"] = json!(c);
        }
        let page = call(r, "idx_addressActivity", json!([ah(A), o])).await;
        for it in page["items"].as_array().unwrap() {
            seen.push((it["tx"]["block"].as_i64().unwrap(), it["tx"]["tx_index"].as_i64().unwrap()));
        }
        match page["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_string()),
            None => break,
        }
    }
    // tx rows: b1(2) b2(2) b3 b4 b6 b11 b12 b16 b17 b19 = 12, plus b5 (token mint to A) = 13
    assert_eq!(seen.len(), 13, "{seen:?}");
    let mut sorted = seen.clone();
    sorted.sort_by(|x, y| y.cmp(x));
    sorted.dedup();
    assert_eq!(sorted, seen);
    let tok = call(r, "idx_addressActivity", json!([ah(A), {"kinds": ["token"]}])).await;
    assert_eq!(tok["items"].as_array().unwrap().len(), 5); // b4 b5 b6 b16 b19
    let b4 = tok["items"].as_array().unwrap().iter().find(|i| i["tx"]["block"] == 4).unwrap();
    assert_eq!(b4["token_transfers"][0]["amount"], "1000");
    assert_eq!(b4["direction"], "out");
    let filt = call(r, "idx_addressActivity", json!([ah(A), {"counterparty": ah(C), "kinds": ["tx"]}])).await;
    assert_eq!(filt["items"].as_array().unwrap().len(), 1); // b1 A->C (b16/b19 are A->TOKEN/NFT)
    let big = call(r, "idx_addressActivity", json!([ah(A), {"min_value_wei": eth(3).to_string(), "kinds": ["tx"]}])).await;
    assert_eq!(big["items"].as_array().unwrap().len(), 3); // 5 ETH (failed), 3 ETH, 4 ETH
    let failed_only = call(r, "idx_addressActivity", json!([ah(A), {"status": "failed"}])).await;
    assert_eq!(failed_only["items"].as_array().unwrap().len(), 1);
    let wd = call(r, "idx_addressActivity", json!([ah(V)])).await;
    let wd = wd["items"].as_array().unwrap();
    assert_eq!(wd.len(), 2);
    assert_eq!(wd[0]["kind"], "withdrawal");
    assert_eq!(wd[0]["withdrawal"]["block"], 9);
    let ranged = call(r, "idx_addressActivity", json!([ah(A), {"from_block": 11, "to_block": 12}])).await;
    assert_eq!(ranged["items"].as_array().unwrap().len(), 2);

    let daily = call(r, "idx_addressDaily", json!([ah(A), {"days": 2}])).await;
    let daily = daily.as_array().unwrap();
    assert_eq!(daily.len(), 2);
    assert_eq!(daily[0]["tx_out"], 5); // yesterday: b1 x2, b3, b4, b6
    assert_eq!(daily[0]["tx_failed"], 1);
    assert_eq!(daily[0]["wei_out"], s(eth(3)));
    assert_eq!(daily[1]["tx_out"], 4); // today: b11, b12, b16, b19
    assert_eq!(daily[1]["wei_out"], s(eth(7)));

    let cps = call(r, "idx_counterparties", json!([ah(A), {"sort": "volume"}])).await;
    let cps = cps["items"].as_array().unwrap();
    assert_eq!(cps.len(), 4);
    let h1 = hx(&mock.chain.lock().unwrap().tx_hash(1, 0));
    assert_eq!(cps[0]["address"], call(r, "idx_tx", json!([h1])).await["to"]);
    assert_eq!(cps[0]["total_wei"], s(eth(8)));
    assert_eq!(cps[1]["total_wei"], s(eth(2)));
    let paged = call(r, "idx_counterparties", json!([ah(A), {"limit": 3}])).await;
    assert_eq!(paged["items"].as_array().unwrap().len(), 3);
    let rest = call(r, "idx_counterparties", json!([ah(A), {"limit": 3, "cursor": paged["next_cursor"]}])).await;
    assert_eq!(rest["items"].as_array().unwrap().len(), 1);
    let payers = call(r, "idx_counterparties", json!([ah(B), {"direction": "in"}])).await;
    assert_eq!(payers["items"].as_array().unwrap().len(), 2); // A, C

    let cnt = call(r, "idx_txCount", json!([ah(A)])).await;
    assert_eq!(cnt, json!({"total": 12, "out": 10, "in": 2}));

    // --- pair
    let pair = call(r, "idx_pairSummary", json!([ah(A), ah(B)])).await;
    assert_eq!(pair["a_to_b"]["tx_count"], 3);
    assert_eq!(pair["a_to_b"]["total_wei"], s(eth(8)));
    assert_eq!(pair["a_to_b"]["first_seen"]["block"], 1);
    assert_eq!(pair["a_to_b"]["last_seen"]["block"], 12);
    assert_eq!(pair["b_to_a"]["tx_count"], 1);
    assert_eq!(call(r, "idx_pairSummary", json!([ah(B), ah(V)])).await["a_to_b"], Value::Null);
    let ptx = call(r, "idx_pairTxs", json!([ah(A), ah(B)])).await;
    assert_eq!(ptx["items"].as_array().unwrap().len(), 4); // includes the failed one
    let ptx_ok = call(r, "idx_pairTxs", json!([ah(A), ah(B), {"status": "success", "order": "asc"}])).await;
    let blocks: Vec<i64> = ptx_ok["items"].as_array().unwrap().iter().map(|t| t["block"].as_i64().unwrap()).collect();
    assert_eq!(blocks, vec![1, 11, 12]);
    assert_eq!(call(r, "idx_hasSentTo", json!([ah(A), ah(B)])).await, true);
    assert_eq!(call(r, "idx_hasSentTo", json!([ah(B), ah(V)])).await, false);

    // --- spending
    let sp = call(r, "idx_spent", json!([ah(A), {"to": ah(B), "window_secs": 604800}])).await;
    assert_eq!(sp["total_wei"], s(eth(8)));
    assert_eq!(sp["tx_count"], 3);
    let sp_all = call(r, "idx_spent", json!([ah(A), {"include_fees": true}])).await;
    assert_eq!(sp_all["total_wei"], s(eth(10)));
    assert_eq!(sp_all["tx_count"], 9);
    assert_eq!(sp_all["fees_wei"], s(a_fees));
    let sp_late = call(r, "idx_spent", json!([ah(A), {"from_block": 11}])).await;
    assert_eq!(sp_late["total_wei"], s(eth(7)));
    let rec = call(r, "idx_received", json!([ah(B)])).await;
    assert_eq!(rec["total_wei"], s(eth(8) + huge()));
    assert_eq!(rec["tx_count"], 4);
    let rec_c = call(r, "idx_received", json!([ah(B), {"from": ah(C)}])).await;
    assert_eq!(rec_c["total_wei"], s(huge()));
    let rec_v = call(r, "idx_received", json!([ah(V), {"include_withdrawals": true}])).await;
    assert_eq!(rec_v["withdrawals_wei"], s(gwei(1_500_000)));
    let sbc = call(r, "idx_spendByCounterparty", json!([ah(A)])).await;
    let sbc = sbc["items"].as_array().unwrap();
    assert_eq!(sbc[0]["total_wei"], s(eth(8)));
    assert_eq!(sbc[1]["total_wei"], s(eth(2)));
    let we = call(r, "idx_wouldExceed", json!([ah(A), eth(10).to_string(), 1])).await;
    assert_eq!(we["exceeds"], true);
    assert_eq!(we["current_wei"], s(eth(10)));
    assert_eq!(we["remaining_wei"], "0");
    let we2 = call(r, "idx_wouldExceed", json!([ah(A), eth(10).to_string(), eth(2).to_string(), {"to": ah(B)}])).await;
    assert_eq!(we2["exceeds"], false);
    assert_eq!(we2["after_wei"], s(eth(10)));

    // --- transactions
    let h4 = hx(&mock.chain.lock().unwrap().tx_hash(4, 0));
    let t4 = call(r, "idx_tx", json!([h4])).await;
    assert_eq!(t4["selector"], SEL_TRANSFER);
    assert_eq!(t4["token_transfers"].as_array().unwrap().len(), 1);
    assert_eq!(t4["token_transfers"][0]["token"], call(r, "idx_tokenInfo", json!([ah(TOKEN)])).await["token"]);
    assert_eq!(call(r, "idx_tx", json!([hx(&[9u8; 32])])).await, Value::Null);
    let n2 = call(r, "idx_txByNonce", json!([ah(A), 2])).await;
    assert_eq!(n2["status"], "failed");
    assert_eq!(n2["block"], 2);
    let cc = call(r, "idx_contractCalls", json!([ah(TOKEN), {"selector": SEL_TRANSFER}])).await;
    assert_eq!(cc["items"].as_array().unwrap().len(), 1);
    let cc_all = call(r, "idx_contractCalls", json!([ah(TOKEN)])).await;
    assert_eq!(cc_all["items"].as_array().unwrap().len(), 3); // b4, b5, b16
    let cc_c = call(r, "idx_contractCalls", json!([ah(TOKEN), {"caller": ah(C)}])).await;
    assert_eq!(cc_c["items"].as_array().unwrap().len(), 1);

    // --- tokens
    let tt = call(r, "idx_tokenTransfers", json!([ah(A)])).await;
    assert_eq!(tt["items"].as_array().unwrap().len(), 5);
    let tt_in = call(r, "idx_tokenTransfers", json!([ah(A), {"direction": "in"}])).await;
    let tt_in = tt_in["items"].as_array().unwrap();
    assert_eq!(tt_in.len(), 1);
    assert_eq!(tt_in[0]["mint"], true);
    let tt_nft = call(r, "idx_tokenTransfers", json!([ah(A), {"kind": 721}])).await;
    assert_eq!(tt_nft["items"].as_array().unwrap().len(), 2);
    let tt_page = call(r, "idx_tokenTransfers", json!([ah(A), {"limit": 2}])).await;
    let tt_page2 = call(r, "idx_tokenTransfers", json!([ah(A), {"limit": 2, "cursor": tt_page["next_cursor"]}])).await;
    let tt_page3 = call(r, "idx_tokenTransfers", json!([ah(A), {"limit": 2, "cursor": tt_page2["next_cursor"]}])).await;
    assert_eq!(tt_page3["items"].as_array().unwrap().len(), 1);
    assert_eq!(tt_page3["next_cursor"], Value::Null);
    let act = call(r, "idx_tokenActivity", json!([ah(TOKEN)])).await;
    let act = act["items"].as_array().unwrap();
    assert_eq!(act.len(), 3);
    assert_eq!(act[0]["block"], 16);
    let info = call(r, "idx_tokenInfo", json!([ah(TOKEN)])).await;
    assert_eq!(info["name"], "Test USD");
    assert_eq!(info["symbol"], "TUSD");
    assert_eq!(info["decimals"], 6);
    assert_eq!(info["kind"], 20);
    assert_eq!(info["transfer_count"], 3);
    let ninfo = call(r, "idx_tokenInfo", json!([ah(NFT)])).await;
    assert_eq!(ninfo["kind"], 721);
    assert_eq!(ninfo["name"], Value::Null);
    assert_eq!(ninfo["metadata_loaded"], true);
    let bal = call(r, "idx_tokenBalance", json!([ah(TOKEN), ah(A)])).await;
    assert_eq!(bal["balance"], "3995"); // +5000 mint, -1000, -5
    assert_eq!(bal["decimals"], 6);
    assert_eq!(bal["consistent"], true);
    assert_eq!(call(r, "idx_tokenBalance", json!([ah(TOKEN), ah(B)])).await["balance"], "1000");
    assert_eq!(call(r, "idx_tokenBalance", json!([ah(TOKEN), ah(A), {"to_block": 4}])).await["balance"], "0");
    assert_eq!(call(r, "idx_tokenBalance", json!([ah(NFT), ah(C)])).await["balance"], "1");
    let top = call(r, "idx_topTokens", json!([])).await;
    let top = top["items"].as_array().unwrap();
    assert_eq!(top[0]["symbol"], "TUSD");
    assert_eq!(top[0]["transfers"], 3);
    assert_eq!(top[1]["kind"], 721);

    // --- gas
    let fp = call(r, "idx_feesPaid", json!([ah(A)])).await;
    assert_eq!(fp["fees_wei"], s(a_fees));
    assert_eq!(fp["tx_count"], 10);
    let gs = call(r, "idx_gasPriceStats", json!([{"from_block": 0, "percentiles": [50, 100]}])).await;
    assert_eq!(gs["tx_count"], 15);
    assert_eq!(gs["effective_price_wei"]["p50"], one_gwei.to_string());
    assert_eq!(gs["effective_price_wei"]["p100"], (100 * one_gwei).to_string());
    assert_eq!(gs["priority_fee_wei"]["p50"], (one_gwei - 7).to_string());
    assert_eq!(gs["base_fee_wei"]["latest"], "7");
    let gs_last = call(r, "idx_gasPriceStats", json!([{"last_n_blocks": 5}])).await;
    assert_eq!(gs_last["from_block"], 16);
    let me = call(r, "idx_mostExpensiveTx", json!([])).await;
    assert_eq!(me["block"], 12);
    let me_c = call(r, "idx_mostExpensiveTx", json!([{"address": ah(C)}])).await;
    assert_eq!(me_c["block"], 5);

    // --- blocks & network
    let ts5 = mock.chain.lock().unwrap().ts(5) as i64;
    assert_eq!(call(r, "idx_blockAtTime", json!([ts5 + 5])).await["block"], 5);
    assert_eq!(call(r, "idx_blockAtTime", json!([0])).await, Value::Null);
    let b3 = call(r, "idx_block", json!([3])).await;
    assert_eq!(b3["tx_count"], 1);
    assert_eq!(b3["gas_used"], 100_000);
    assert_eq!(call(r, "idx_block", json!([999])).await, Value::Null);
    let nd = call(r, "idx_networkDaily", json!([{"days": 2}])).await;
    let nd = nd.as_array().unwrap();
    assert_eq!(nd.len(), 2);
    assert_eq!(nd[0]["blocks"], 10); // blocks 0..=9 are before midnight
    assert_eq!(nd[0]["tx_count"], 9);
    assert_eq!(nd[0]["tx_failed"], 1);
    assert_eq!(nd[0]["new_contracts"], 1);
    assert_eq!(nd[1]["blocks"], 11);
    assert_eq!(nd[1]["tx_count"], 6);
    assert!(nd[0]["active_addresses"].as_i64().unwrap() >= 5);
    let topa = call(r, "idx_topAddresses", json!([{"by": "sent", "days": 2}])).await;
    let topa = topa["items"].as_array().unwrap();
    assert_eq!(topa[0]["value"], s(huge()));
    assert_eq!(topa[1]["value"], s(eth(10)));
    let nc = call(r, "idx_newContracts", json!([])).await;
    let nc = nc["items"].as_array().unwrap();
    assert_eq!(nc.len(), 1);
    assert_eq!(nc[0]["block"], 3);
    assert_eq!(nc[0]["contract"], call(r, "idx_addressSummary", json!([ah(CONTRACT)])).await["address"]);
    assert_eq!(call(r, "idx_newContracts", json!([{"creator": ah(B)}])).await["items"], json!([]));

    // --- params / errors
    let bad = post_json(r, json!({"jsonrpc": "2.0", "id": 7, "method": "idx_spent", "params": ["0x12"]})).await;
    assert_eq!(bad["error"]["code"], -32602);
    assert_eq!(bad["id"], 7);
    let unknown = post_json(r, json!({"jsonrpc": "2.0", "id": 1, "method": "idx_nope", "params": []})).await;
    assert_eq!(unknown["error"]["code"], -32601);
    let beyond = post_json(r, json!({"jsonrpc": "2.0", "id": 1, "method": "idx_spent", "params": [ah(A), {"to_block": 99}]})).await;
    assert_eq!(beyond["error"]["code"], -32001);
    let mixed = post_json(r, json!({"jsonrpc": "2.0", "id": 1, "method": "idx_spent", "params": [ah(A), {"to_block": 3, "window_secs": 5}]})).await;
    assert_eq!(mixed["error"]["code"], -32602);

    // --- HTTP pages
    let (code, idx_page) = get_json(r, "/").await;
    assert_eq!(code, 200);
    assert_eq!(idx_page["methods"].as_array().unwrap().len(), 30);
    let (code, _) = get_json(r, "/health").await;
    assert_eq!(code, 200);
}

/// Index chain X, switch the node to chain Y (fork at 14, first shorter, then longer).
/// The result must equal a fresh index of Y, table by table.
#[tokio::test(flavor = "multi_thread")]
async fn reorg_matches_fresh_index() {
    let mock = start_mock(chain_x()).await;
    let mut cx = ctx(&mock);
    cx.idx.sync_to_head().await.unwrap();

    mock.set(chain_y(19)); // head 18 < our tip 20, and 15..18 differ
    cx.idx.sync_to_head().await.unwrap();
    let reorg = cx.sh.last_reorg.lock().unwrap().unwrap();
    assert_eq!(reorg.fork_block, 14);
    assert_eq!(reorg.depth, 6);

    mock.set(chain_y(23));
    cx.idx.sync_to_head().await.unwrap();
    assert_eq!(call(&cx.router, "idx_syncStatus", json!([])).await["indexed_block"], 22);

    let mut fresh = ctx(&mock);
    fresh.idx.sync_to_head().await.unwrap();

    let d1 = dump(&cx.db, 1);
    let d2 = dump(&fresh.db, 1);
    for (name, rows) in &d1 {
        let other = &d2.iter().find(|(n, _)| n == name).unwrap().1;
        assert_eq!(rows, other, "table {name} differs after reorg");
        assert!(!rows.is_empty() || name == "tokens_unused", "table {name} empty");
    }
    // F (only on chain X) is gone; E (only on chain Y) is present
    assert_eq!(call(&cx.router, "idx_addressSummary", json!([ah(F)])).await, Value::Null);
    assert_eq!(call(&cx.router, "idx_addressSummary", json!([ah(E)])).await["tx_out"], 1);
    assert_eq!(call(&cx.router, "idx_tokenBalance", json!([ah(TOKEN), ah(E)])).await["balance"], "10");
}

/// Canonical dump of every table with address ids resolved, so two databases can be compared.
fn dump(db: &TestDb, chain_id: u64) -> Vec<(String, Vec<String>)> {
    let url = db.url.clone();
    off_runtime(move || dump_blocking(&url, chain_id))
}

fn dump_blocking(url: &str, chain_id: u64) -> Vec<(String, Vec<String>)> {
    let c = std::cell::RefCell::new(postgres::Client::connect(url, postgres::NoTls).unwrap());
    c.borrow_mut().batch_execute(&format!("SET search_path TO chain_{chain_id}")).unwrap();
    let q = |sql: &str| -> Vec<String> {
        let rows = c.borrow_mut().query(&format!("SELECT x::text FROM ({sql}) x"), &[]).unwrap();
        let mut v: Vec<String> = rows.iter().map(|r| r.get(0)).collect();
        v.sort();
        v
    };
    let ad = |col: &str| format!("(SELECT addr FROM addresses WHERE id = {col})");
    vec![
        ("addresses".into(), q("SELECT addr, first_block, is_contract FROM addresses")),
        ("blocks".into(), q(&format!("SELECT number, hash, parent_hash, ts, {}, gas_used, base_fee, tx_count, withdrawal_count FROM blocks", ad("miner_id")))),
        ("transactions".into(), q(&format!(
            "SELECT block, tx_index, hash, {}, {}, {}, nonce, value, gas_used, gas_price, priority_fee, fee, status, selector FROM transactions",
            ad("from_id"), ad("to_id"), ad("created_id")))),
        ("appearances".into(), q(&format!("SELECT {}, block, tx_index, roles FROM appearances", ad("address_id")))),
        ("token_transfers".into(), q(&format!(
            "SELECT block, log_index, tx_index, {}, {}, {}, amount, nft_id FROM token_transfers", ad("token_id"), ad("from_id"), ad("to_id")))),
        ("tokens".into(), q(&format!("SELECT {}, kind, first_block, transfer_count FROM tokens", ad("token_id")))),
        ("withdrawals".into(), q(&format!("SELECT block, idx, validator, {}, amount_gwei FROM withdrawals", ad("address_id")))),
        ("address_daily".into(), q(&format!(
            "SELECT {}, day, tx_out, tx_in, tx_failed, wei_out, wei_in, fee_wei, wd_count, withdrawn_gwei, tt_out, tt_in FROM address_daily",
            ad("address_id")))),
        ("pairs".into(), q(&format!("SELECT {}, {}, tx_count, wei_total, first_block, last_block FROM pairs", ad("from_id"), ad("to_id")))),
        ("network_daily".into(), q("SELECT * FROM network_daily")),
    ]
}

fn chain_schemas(db: &TestDb) -> Vec<String> {
    let url = db.url.clone();
    off_runtime(move || {
        let mut c = postgres::Client::connect(&url, postgres::NoTls).unwrap();
        let rows = c.query("SELECT nspname::text FROM pg_namespace WHERE nspname LIKE 'chain\\_%' ORDER BY 1", &[]).unwrap();
        rows.iter().map(|r| r.get(0)).collect()
    })
}

/// The API's role can read the chain schema but not change it, even with an explicit read-write transaction.
#[tokio::test(flavor = "multi_thread")]
async fn reader_role_is_read_only() {
    let mock = start_mock(chain_x()).await;
    let mut cx = ctx(&mock);
    cx.idx.sync_to_head().await.unwrap();
    let url = cx.db.reader_url.clone();
    let (blocks, insert, delete, create) = off_runtime(move || {
        let mut c = postgres::Client::connect(&url, postgres::NoTls).unwrap();
        c.batch_execute("SET search_path TO chain_1").unwrap();
        let blocks: i64 = c.query_one("SELECT COUNT(*) FROM blocks", &[]).unwrap().get(0);
        let try_sql = |c: &mut postgres::Client, sql: &str| {
            c.batch_execute(&format!("BEGIN READ WRITE; {sql}; COMMIT")).map_err(|e| {
                let _ = c.batch_execute("ROLLBACK");
                e.as_db_error().map(|d| d.message().to_string()).unwrap_or_default()
            })
        };
        let insert = try_sql(&mut c, "INSERT INTO meta (k, v) VALUES ('x', 'y')");
        let delete = try_sql(&mut c, "DELETE FROM blocks");
        let create = try_sql(&mut c, "CREATE TABLE chain_1.evil (x int)");
        (blocks, insert, delete, create)
    });
    assert_eq!(blocks, 21);
    for (what, res) in [("insert", insert), ("delete", delete), ("create", create)] {
        let msg = res.expect_err(what);
        assert!(msg.contains("permission denied"), "{what}: {msg}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn network_reset_switches_database() {
    let mock = start_mock(chain_x()).await;
    let mut cx = ctx(&mock);
    cx.idx.sync_to_head().await.unwrap();
    assert_eq!(chain_schemas(&cx.db), vec!["chain_1"]);

    let mut next = chain_y(6);
    next.chain_id = 2;
    next.salts = vec![9; 6];
    mock.set(next);
    cx.idx.sync_to_head().await.unwrap();

    assert_eq!(chain_schemas(&cx.db), vec!["chain_2"], "old chain schema must be dropped");
    let stats = call(&cx.router, "idx_stats", json!([])).await;
    assert_eq!(stats["chain_id"], 2);
    assert_eq!(stats["blocks"], 6);
    let sum = call(&cx.router, "idx_addressSummary", json!([ah(A)])).await;
    assert_eq!(sum["tx_out"], 4); // only blocks 0..=5 of the new chain: b1 x2, b3, b4
}

#[tokio::test(flavor = "multi_thread")]
async fn forwarding_and_cache() {
    let mut chain = chain_x();
    chain.finalized = Some(10);
    let mock = start_mock(chain).await;
    let mut cx = ctx(&mock);
    cx.idx.sync_to_head().await.unwrap();
    let r = &cx.router;

    // forwarded unchanged
    assert_eq!(call(r, "eth_getBalance", json!([ah(A), "latest"])).await, "0x1234");
    let unknown = post_json(r, json!({"jsonrpc": "2.0", "id": 3, "method": "eth_nope", "params": []})).await;
    assert_eq!(unknown["error"]["code"], -32601);
    assert_eq!(unknown["id"], 3);

    // mixed batch: local + forwarded, original ids and order preserved
    let batch = post_json(r, json!([
        {"jsonrpc": "2.0", "id": "x", "method": "idx_block", "params": [3]},
        {"jsonrpc": "2.0", "id": 5, "method": "eth_getBalance", "params": [ah(A), "latest"]},
        {"jsonrpc": "2.0", "id": 5, "method": "eth_chainId", "params": []},
        {"jsonrpc": "2.0", "id": null, "method": "idx_hasSentTo", "params": [ah(A), ah(B)]},
    ]))
    .await;
    let batch = batch.as_array().unwrap();
    assert_eq!(batch.len(), 4);
    assert_eq!(batch[0]["id"], "x");
    assert_eq!(batch[0]["result"]["number"], 3);
    assert_eq!(batch[1]["id"], 5);
    assert_eq!(batch[1]["result"], "0x1234");
    assert_eq!(batch[2]["result"], "0x1");
    assert_eq!(batch[3]["result"], true);

    // cache: final tx (block 4 <= finalized 10) is fetched from Geth once
    let h4 = hx(&mock.chain.lock().unwrap().tx_hash(4, 0));
    let before = mock.calls("eth_getTransactionByHash");
    for _ in 0..3 {
        let t = call(r, "eth_getTransactionByHash", json!([h4.to_uppercase().replace("0X", "0x")])).await;
        assert_eq!(t["blockNumber"], "0x4");
    }
    assert_eq!(mock.calls("eth_getTransactionByHash") - before, 1);

    // not final yet (block 12 > 10): always goes to Geth
    let h12 = hx(&mock.chain.lock().unwrap().tx_hash(12, 0));
    let before = mock.calls("eth_getTransactionByHash");
    call(r, "eth_getTransactionByHash", json!([h12])).await;
    call(r, "eth_getTransactionByHash", json!([h12])).await;
    assert_eq!(mock.calls("eth_getTransactionByHash") - before, 2);

    // not found: never cached
    let before = mock.calls("eth_getTransactionByHash");
    assert_eq!(call(r, "eth_getTransactionByHash", json!([hx(&[3u8; 32])])).await, Value::Null);
    assert_eq!(call(r, "eth_getTransactionByHash", json!([hx(&[3u8; 32])])).await, Value::Null);
    assert_eq!(mock.calls("eth_getTransactionByHash") - before, 2);

    // block by number: tag never cached, final number cached, also inside a batch
    let before = mock.calls("eth_getBlockByNumber");
    call(r, "eth_getBlockByNumber", json!(["latest", false])).await;
    call(r, "eth_getBlockByNumber", json!(["latest", false])).await;
    call(r, "eth_getBlockByNumber", json!(["0x5", false])).await;
    let b = post_json(r, json!([{"jsonrpc": "2.0", "id": 1, "method": "eth_getBlockByNumber", "params": ["0x5", false]}])).await;
    assert_eq!(b[0]["result"]["number"], "0x5");
    assert_eq!(mock.calls("eth_getBlockByNumber") - before, 3);

    let stats = call(r, "idx_stats", json!([])).await;
    assert!(stats["cache"]["hits"].as_u64().unwrap() >= 3);
    assert!(stats["cache"]["entries"].as_u64().unwrap() >= 2);
}
