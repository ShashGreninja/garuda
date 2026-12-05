//! The GraphQL service: reads the indexer's Postgres data with the read-only login, finds the chain
//! and heads from the database alone, and gives the same answers as the JSON-RPC.

mod common;

use axum::body::Body;
use axum::http::Request;
use alloy_primitives::U256;
use common::*;
use http_body_util::BodyExt;
use indexer::config::Config;
use indexer::ingest::Indexer;
use indexer::rpc::Rpc;
use indexer::state::Shared;
use serde_json::{json, Value};
use tower::ServiceExt;

const A: u8 = 0xaa;
const B: u8 = 0xbb;
const C: u8 = 0xcc;
const V: u8 = 0xdd;
const TOKEN: u8 = 0x70;
const NFT: u8 = 0x71;
const CONTRACT: u8 = 0xc0;

/// ETH transfers (one failed), a contract deployment, ERC-20 transfer and mint, an NFT, withdrawals.
fn chain() -> Chain {
    let mut b = vec![Block::default(); 12];
    b[1].txs = vec![tx(A, B, eth(1), 0), tx(A, C, eth(2), 1)];
    let mut failed = tx(A, B, eth(5), 2);
    failed.ok = false;
    b[2].txs = vec![tx(B, A, eth(1) / U256::from(2u64), 0), failed];
    let mut create = tx(A, 0, U256::ZERO, 3);
    create.to = None;
    create.created = Some(CONTRACT);
    b[3].txs = vec![create];
    let mut erc20 = tx(A, TOKEN, U256::ZERO, 4);
    erc20.input = format!("0xa9059cbb{}", "0".repeat(128));
    erc20.logs = vec![Log::Erc20 { token: TOKEN, from: a(A), to: a(B), amount: 1000 }];
    b[4].txs = vec![erc20];
    let mut mint = tx(C, TOKEN, U256::ZERO, 0);
    mint.logs = vec![Log::Erc20 { token: TOKEN, from: [0u8; 20], to: a(A), amount: 5000 }];
    b[5].txs = vec![mint];
    let mut nft = tx(A, NFT, U256::ZERO, 5);
    nft.logs = vec![Log::Erc721 { token: NFT, from: A, to: B, id: 7 }];
    b[6].txs = vec![nft];
    b[8].withdrawals = vec![(11, V, 1_000_000)];
    b[9].txs = vec![tx(A, B, eth(3), 6)];
    Chain { chain_id: 7, genesis_ts: start_of_yesterday(), salts: vec![1; 12], blocks: b, finalized: Some(6) }
}

struct Setup {
    _db: TestDb,
    rpc_router: axum::Router,
    gql_router: axum::Router,
}

/// Index the mock chain with the indexer, then start a GraphQL service that knows only the
/// read-only database URL (no Geth, no shared memory with the indexer).
async fn setup() -> Setup {
    let mock = start_mock(chain()).await;
    let db = TestDb::new();
    let cfg = Config {
        rpc_url: mock.url.clone(),
        database_url: db.url.clone(),
        database_read_url: db.reader_url.clone(),
        db_reader_role: Some(db.reader_role.clone()),
        ..Config::default()
    };
    let sh = Shared::new(cfg);
    let rpc = Rpc::new(mock.url.clone());
    Indexer::new(sh.clone(), rpc.clone()).sync_to_head().await.unwrap();

    let gsh = Shared::new(Config { database_read_url: db.reader_url.clone(), cache_max_bytes: 0, ..Config::default() });
    let (g2, url) = (gsh.clone(), db.reader_url.clone());
    assert!(off_runtime(move || indexer::graphql::follow::follow_once(&g2, &url).unwrap()), "chain not found");
    Setup { _db: db, rpc_router: indexer::api::router(sh, rpc), gql_router: indexer::graphql::router(gsh, true) }
}

async fn gql(router: &axum::Router, query: &str) -> Value {
    let body = json!({ "query": query }).to_string();
    let req = Request::post("/").header("content-type", "application/json").body(Body::from(body)).unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_status_matches_json_rpc() {
    let s = setup().await;
    let r = gql(&s.gql_router, "{ syncStatus { chainId indexedBlock nodeHead safeBlock finalizedBlock blocksBehind backfillDone lastReorg { depth } } }").await;
    assert!(r.get("errors").is_none(), "{r}");
    let g = &r["data"]["syncStatus"];
    let j = call(&s.rpc_router, "idx_syncStatus", json!([])).await;
    assert_eq!(g["chainId"], 7);
    for (gk, jk) in [
        ("chainId", "chain_id"),
        ("indexedBlock", "indexed_block"),
        ("nodeHead", "node_head"),
        ("safeBlock", "safe_block"),
        ("finalizedBlock", "finalized_block"),
        ("blocksBehind", "blocks_behind"),
        ("backfillDone", "backfill_done"),
        ("lastReorg", "last_reorg"),
    ] {
        assert_eq!(g[gk], j[jk], "{gk} differs from JSON-RPC {jk}");
    }
}

/// Run a query that must succeed; return `data`.
async fn ok(router: &axum::Router, query: &str) -> Value {
    let r = gql(router, query).await;
    assert!(r.get("errors").is_none(), "query failed: {r}\n{query}");
    r["data"].clone()
}

/// The first error's message and code.
async fn err(router: &axum::Router, query: &str) -> (String, Value) {
    let r = gql(router, query).await;
    let e = &r["errors"][0];
    assert!(e.is_object(), "expected an error: {r}");
    (e["message"].as_str().unwrap_or("").to_string(), e["extensions"]["code"].clone())
}

fn hashes(items: &Value, path: &[&str]) -> Vec<Value> {
    items.as_array().unwrap().iter().map(|i| path.iter().fold(i.clone(), |v, k| v[*k].clone())).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn account_fields_match_json_rpc() {
    let s = setup().await;
    let (g, r) = (&s.gql_router, &s.rpc_router);
    let q = format!(
        r#"{{ account(address: "{a}") {{
            address
            summary {{ isContract txOut txIn txFailed weiOut weiIn feesPaidWei nextNonce counterpartiesOut firstSeen {{ block timestamp }} }}
            txCount {{ total out in }}
            spent {{ totalWei txCount }}
            spentToB: spent(to: "{b}", includeFees: true) {{ totalWei txCount feesWei }}
            received(includeWithdrawals: true) {{ totalWei txCount withdrawalsWei }}
            feesPaid {{ feesWei txCount avgGasPriceWei avgGasUsed }}
            wouldExceed(capWei: "5000000000000000000", amountWei: "1") {{ exceeds currentWei remainingWei }}
            hasSentTo(to: "{c}")
            daily(days: 3) {{ day txOut weiOut }}
            counterparties(sort: VOLUME) {{ items {{ account {{ address }} txCount totalWei }} pageInfo {{ hasNextPage }} }}
            spendByCounterparty {{ items {{ account {{ address }} totalWei txCount }} }}
            tokenBalance(token: "{t}") {{ balance kind consistent }}
            tokenTransfers(first: 10) {{ items {{ amount nftId kind token {{ address }} from {{ address }} to {{ address }} }} }}
            byNonce: transaction(nonce: 4) {{ hash tokenTransfers {{ amount }} }}
            mostExpensiveTransaction {{ hash }}
            contractsCreated {{ items {{ contract {{ address }} creator {{ address }} }} }}
        }} }}"#,
        a = ah(A), b = ah(B), c = ah(C), t = ah(TOKEN)
    );
    let d = ok(g, &q).await;
    let x = &d["account"];

    let sum = call(r, "idx_addressSummary", json!([ah(A)])).await;
    for (gk, jk) in [("isContract", "is_contract"), ("txOut", "tx_out"), ("txIn", "tx_in"), ("txFailed", "tx_failed"),
                     ("weiOut", "wei_out"), ("weiIn", "wei_in"), ("feesPaidWei", "fees_paid_wei"), ("nextNonce", "next_nonce"),
                     ("counterpartiesOut", "counterparties_out")] {
        assert_eq!(x["summary"][gk], sum[jk], "summary.{gk}");
    }
    assert_eq!(x["summary"]["firstSeen"], sum["first_seen"]);
    assert_eq!(x["address"].as_str().unwrap().to_lowercase(), ah(A));

    let tc = call(r, "idx_txCount", json!([ah(A)])).await;
    assert_eq!((x["txCount"]["total"].clone(), x["txCount"]["in"].clone()), (tc["total"].clone(), tc["in"].clone()));
    let sp = call(r, "idx_spent", json!([ah(A)])).await;
    assert_eq!((x["spent"]["totalWei"].clone(), x["spent"]["txCount"].clone()), (sp["total_wei"].clone(), sp["tx_count"].clone()));
    assert_eq!(x["spent"]["totalWei"], (eth(6)).to_string()); // 1 + 2 + 3; the failed 5 doesn't count
    let spb = call(r, "idx_spent", json!([ah(A), {"to": ah(B), "include_fees": true}])).await;
    assert_eq!(x["spentToB"]["totalWei"], spb["total_wei"]);
    assert_eq!(x["spentToB"]["feesWei"], spb["fees_wei"]);
    let rc = call(r, "idx_received", json!([ah(A), {"include_withdrawals": true}])).await;
    assert_eq!(x["received"]["totalWei"], rc["total_wei"]);
    assert_eq!(x["received"]["withdrawalsWei"], rc["withdrawals_wei"]);
    let fp = call(r, "idx_feesPaid", json!([ah(A)])).await;
    assert_eq!(x["feesPaid"]["feesWei"], fp["fees_wei"]);
    assert_eq!(x["feesPaid"]["avgGasUsed"], fp["avg_gas_used"]);
    let we = call(r, "idx_wouldExceed", json!([ah(A), "5000000000000000000", "1"])).await;
    assert_eq!(x["wouldExceed"]["exceeds"], we["exceeds"]);
    assert_eq!(x["wouldExceed"]["remainingWei"], we["remaining_wei"]);
    assert_eq!(x["hasSentTo"], true);
    let daily = call(r, "idx_addressDaily", json!([ah(A), {"days": 3}])).await;
    assert_eq!(hashes(&x["daily"], &["weiOut"]), hashes(&daily, &["wei_out"]));

    let cp = call(r, "idx_counterparties", json!([ah(A), {"sort": "volume"}])).await;
    assert_eq!(hashes(&x["counterparties"]["items"], &["account", "address"]), hashes(&cp["items"], &["address"]));
    assert_eq!(hashes(&x["counterparties"]["items"], &["totalWei"]), hashes(&cp["items"], &["total_wei"]));
    let sbc = call(r, "idx_spendByCounterparty", json!([ah(A)])).await;
    assert_eq!(hashes(&x["spendByCounterparty"]["items"], &["account", "address"]), hashes(&sbc["items"], &["to"]));

    let tb = call(r, "idx_tokenBalance", json!([ah(TOKEN), ah(A)])).await;
    assert_eq!(x["tokenBalance"]["balance"], tb["balance"]);
    assert_eq!(x["tokenBalance"]["balance"], "4000"); // minted 5000, sent 1000
    assert_eq!(x["tokenBalance"]["kind"], "ERC20");
    let tt = call(r, "idx_tokenTransfers", json!([ah(A), {"limit": 10}])).await;
    assert_eq!(hashes(&x["tokenTransfers"]["items"], &["amount"]), hashes(&tt["items"], &["amount"]));
    assert_eq!(hashes(&x["tokenTransfers"]["items"], &["token", "address"]), hashes(&tt["items"], &["token"]));
    assert_eq!(x["tokenTransfers"]["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "ERC721").count(), 1);

    let n4 = call(r, "idx_txByNonce", json!([ah(A), 4])).await;
    assert_eq!(x["byNonce"]["hash"], n4["hash"]);
    assert_eq!(x["byNonce"]["tokenTransfers"][0]["amount"], "1000");
    let me = call(r, "idx_mostExpensiveTx", json!([{"address": ah(A)}])).await;
    assert_eq!(x["mostExpensiveTransaction"]["hash"], me["hash"]);
    let nc = call(r, "idx_newContracts", json!([{"creator": ah(A)}])).await;
    assert_eq!(hashes(&x["contractsCreated"]["items"], &["contract", "address"]), hashes(&nc["items"], &["contract"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn activity_pages_and_links() {
    let s = setup().await;
    let (g, r) = (&s.gql_router, &s.rpc_router);
    let item = r#"items {
        __typename
        ... on TxActivity { direction roles transaction { hash valueWei status block { number } from { address } } transfers { amount } }
        ... on WithdrawalActivity { withdrawal { amountWei account { address } } }
    } pageInfo { nextCursor hasNextPage }"#;

    // Page through A's activity three items at a time; same order and cursors as JSON-RPC.
    let mut after = Value::Null;
    let mut seen = Vec::new();
    loop {
        let arg = if after.is_null() { String::new() } else { format!(r#", after: {after}"#) };
        let d = ok(g, &format!(r#"{{ account(address: "{}") {{ activity(first: 3{arg}) {{ {item} }} }} }}"#, ah(A))).await;
        let page = &d["account"]["activity"];
        let mut opts = json!({"limit": 3});
        if !after.is_null() {
            opts["cursor"] = after.clone();
        }
        let j = call(r, "idx_addressActivity", json!([ah(A), opts])).await;
        assert_eq!(hashes(&page["items"], &["transaction", "hash"]), hashes(&j["items"], &["tx", "hash"]));
        assert_eq!(page["pageInfo"]["nextCursor"], j["next_cursor"]);
        seen.extend(hashes(&page["items"], &["transaction", "hash"]));
        if page["pageInfo"]["hasNextPage"] == false {
            break;
        }
        after = page["pageInfo"]["nextCursor"].clone();
    }
    assert_eq!(seen.len(), 9, "A appears in 9 transactions");

    // Filters: only successful outgoing transfers to B worth ≥ 2 ETH.
    let d = ok(g, &format!(
        r#"{{ account(address: "{}") {{ activity(direction: OUT, kinds: [TX], status: SUCCESS, counterparty: "{}", minValueWei: "2000000000000000000") {{ {item} }} }} }}"#,
        ah(A), ah(B))).await;
    let items = d["account"]["activity"]["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["transaction"]["valueWei"], eth(3).to_string());
    assert_eq!(items[0]["transaction"]["block"]["number"], 9);
    assert_eq!(items[0]["direction"], "OUT");

    // Withdrawals come back as the other union member.
    let d = ok(g, &format!(r#"{{ account(address: "{}") {{ activity {{ {item} }} }} }}"#, ah(V))).await;
    let w = &d["account"]["activity"]["items"][0];
    assert_eq!(w["__typename"], "WithdrawalActivity");
    assert_eq!(w["withdrawal"]["amountWei"], "1000000000000000");
}

#[tokio::test(flavor = "multi_thread")]
async fn blocks_tokens_pairs_network() {
    let s = setup().await;
    let (g, r) = (&s.gql_router, &s.rpc_router);
    let ts1 = call(r, "idx_block", json!([1])).await["timestamp"].as_i64().unwrap();
    let d = ok(g, &format!(
        r#"{{
          b1: block(number: 1) {{ number hash timestamp txCount miner {{ address }} transactions {{ items {{ hash txIndex to {{ address }} }} }} }}
          atTs: block(at: {ts}) {{ number }}
          missing: block(number: 9999) {{ number }}
          token(address: "{t}") {{ info {{ kind symbol decimals transferCount }} balanceOf(holder: "{b}") {{ balance }}
                                 transfers {{ items {{ amount mint from {{ address }} transaction {{ hash }} }} }} }}
          pair(from: "{a}", to: "{b}") {{ forward {{ txCount totalWei }} reverse {{ txCount totalWei }}
                                         transactions(status: ANY) {{ items {{ hash status }} }} }}
          network {{
            daily(days: 3) {{ day txCount newContracts }}
            topAccounts(by: SENT, days: 3, first: 2) {{ by items {{ account {{ address }} value }} }}
            topTokens {{ items {{ token {{ address }} kind transfers }} }}
            newContracts {{ items {{ contract {{ address }} transaction {{ hash }} }} }}
            gasPriceStats(lastNBlocks: 12, percentiles: [50]) {{ txCount effectivePrice {{ percentile wei }} }}
            stats {{ chainId transactions tokens withdrawals }}
          }}
          syncStatus {{ chainId }}
        }}"#,
        ts = ts1 + 5, t = ah(TOKEN), a = ah(A), b = ah(B))).await;

    let b1 = call(r, "idx_block", json!([1])).await;
    assert_eq!(d["b1"]["hash"], b1["hash"]);
    assert_eq!(d["b1"]["txCount"], 2);
    assert_eq!(d["b1"]["miner"]["address"], b1["miner"]);
    assert_eq!(d["b1"]["transactions"]["items"].as_array().unwrap().len(), 2);
    assert_eq!(d["b1"]["transactions"]["items"][0]["txIndex"], 0);
    assert_eq!(d["b1"]["transactions"]["items"][1]["to"]["address"].as_str().unwrap().to_lowercase(), ah(C));
    let at = call(r, "idx_blockAtTime", json!([ts1 + 5])).await;
    assert_eq!(d["atTs"]["number"], at["block"]);
    assert_eq!(d["missing"], Value::Null);

    let ti = call(r, "idx_tokenInfo", json!([ah(TOKEN)])).await;
    assert_eq!(d["token"]["info"]["symbol"], ti["symbol"]);
    assert_eq!(d["token"]["info"]["decimals"], ti["decimals"]);
    assert_eq!(d["token"]["info"]["transferCount"], 2);
    assert_eq!(d["token"]["balanceOf"]["balance"], "1000");
    let ta = call(r, "idx_tokenActivity", json!([ah(TOKEN)])).await;
    assert_eq!(hashes(&d["token"]["transfers"]["items"], &["transaction", "hash"]), hashes(&ta["items"], &["tx_hash"]));
    assert_eq!(hashes(&d["token"]["transfers"]["items"], &["mint"]), hashes(&ta["items"], &["mint"]));

    let ps = call(r, "idx_pairSummary", json!([ah(A), ah(B)])).await;
    assert_eq!(d["pair"]["forward"]["totalWei"], ps["a_to_b"]["total_wei"]);
    assert_eq!(d["pair"]["reverse"]["totalWei"], ps["b_to_a"]["total_wei"]);
    let pt = call(r, "idx_pairTxs", json!([ah(A), ah(B)])).await;
    assert_eq!(hashes(&d["pair"]["transactions"]["items"], &["hash"]), hashes(&pt["items"], &["hash"]));
    assert!(hashes(&d["pair"]["transactions"]["items"], &["status"]).contains(&json!("FAILED")));

    let n = &d["network"];
    let nd = call(r, "idx_networkDaily", json!([{"days": 3}])).await;
    assert_eq!(hashes(&n["daily"], &["txCount"]), hashes(&nd, &["tx_count"]));
    let top = call(r, "idx_topAddresses", json!([{"by": "sent", "days": 3, "limit": 2}])).await;
    assert_eq!(hashes(&n["topAccounts"]["items"], &["account", "address"]), hashes(&top["items"], &["address"]));
    assert_eq!(hashes(&n["topAccounts"]["items"], &["value"]), hashes(&top["items"], &["value"]));
    let tt = call(r, "idx_topTokens", json!([])).await;
    assert_eq!(hashes(&n["topTokens"]["items"], &["token", "address"]), hashes(&tt["items"], &["token"]));
    let nc = call(r, "idx_newContracts", json!([])).await;
    assert_eq!(hashes(&n["newContracts"]["items"], &["transaction", "hash"]), hashes(&nc["items"], &["tx_hash"]));
    let gs = call(r, "idx_gasPriceStats", json!([{"last_n_blocks": 12, "percentiles": [50]}])).await;
    assert_eq!(n["gasPriceStats"]["txCount"], gs["tx_count"]);
    assert_eq!(n["gasPriceStats"]["effectivePrice"][0]["wei"], gs["effective_price_wei"]["p50"]);
    let st = call(r, "idx_stats", json!([])).await;
    assert_eq!(n["stats"]["transactions"], st["transactions"]);
    assert_eq!(n["stats"]["chainId"], 7);
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_and_limits() {
    let s = setup().await;
    let g = &s.gql_router;
    let (msg, code) = err(g, r#"{ account(address: "0x1234") { summary { txOut } } }"#).await;
    assert_eq!(code, "BAD_INPUT", "{msg}");
    let (_, code) = err(g, r#"{ block(number: 1, at: 5) { number } }"#).await;
    assert_eq!(code, "BAD_INPUT");
    let (msg, _) = err(g, &format!(r#"{{ account(address: "{}") {{ activity(first: 5000) {{ items {{ __typename }} }} }} }}"#, ah(A))).await;
    assert!(msg.contains("limit") || msg.contains("complex"), "{msg}");

    // Each level of links counts toward the depth limit (25).
    let mut deep = String::from("address");
    for _ in 0..9 {
        deep = format!("counterparties(first: 1) {{ items {{ account {{ {deep} }} }} }}");
    }
    let (msg, _) = err(g, &format!(r#"{{ account(address: "{}") {{ {deep} }} }}"#, ah(A))).await;
    assert!(msg.contains("nested too deep"), "{msg}");

    // A page of 1000 transactions with every link expanded is too costly for one query.
    let heavy = r#"items { ... on TxActivity { transaction { hash from { summary { txOut } } to { summary { txOut } }
                   block { number transactions(first: 1000) { items { hash } } } } } }"#;
    let (msg, _) = err(g, &format!(r#"{{ account(address: "{}") {{ activity(first: 1000) {{ {heavy} }} }} }}"#, ah(A))).await;
    assert!(msg.contains("too complex"), "{msg}");

    // One bad field doesn't sink the rest of the request (savepoint per field).
    let r = gql(g, &format!(r#"{{ syncStatus {{ chainId }} bad: account(address: "0x12") {{ summary {{ txOut }} }} good: account(address: "{}") {{ spent {{ txCount }} }} }}"#, ah(A))).await;
    assert_eq!(r["data"]["syncStatus"]["chainId"], 7);
    assert_eq!(r["data"]["good"]["spent"]["txCount"], 6); // every successful send, including 0-value calls
    assert!(r["errors"].as_array().is_some_and(|e| e.len() == 1), "{r}");
}

/// GraphiQL's own schema request (the standard introspection query, `ofType` nested 9 deep) must
/// fit the limits, or the browser page shows "Error fetching schema".
#[tokio::test(flavor = "multi_thread")]
async fn graphiql_schema_request_is_allowed() {
    let s = setup().await;
    let type_ref = (0..9).fold(String::from("kind name"), |inner, _| format!("kind name ofType {{ {inner} }}"));
    let q = format!(
        "query IntrospectionQuery {{ __schema {{ queryType {{ name }} mutationType {{ name }} subscriptionType {{ name }}
           types {{ ...FullType }} directives {{ name description locations args {{ ...InputValue }} }} }} }}
         fragment FullType on __Type {{ kind name description
           fields(includeDeprecated: true) {{ name description args {{ ...InputValue }} type {{ ...TypeRef }} isDeprecated deprecationReason }}
           inputFields {{ ...InputValue }} interfaces {{ ...TypeRef }}
           enumValues(includeDeprecated: true) {{ name description isDeprecated deprecationReason }}
           possibleTypes {{ ...TypeRef }} }}
         fragment InputValue on __InputValue {{ name description type {{ ...TypeRef }} defaultValue }}
         fragment TypeRef on __Type {{ {type_ref} }}"
    );
    let d = ok(&s.gql_router, &q).await;
    assert_eq!(d["__schema"]["queryType"]["name"], "Query");
    assert_eq!(d["__schema"]["mutationType"], Value::Null);
    let names: Vec<&str> = d["__schema"]["types"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    for t in ["Account", "Transaction", "Block", "Token", "TokenTransfer", "Range", "Wei"] {
        assert!(names.contains(&t), "schema is missing {t}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn read_only_and_pages() {
    let s = setup().await;
    // No mutation type exists.
    let r = gql(&s.gql_router, "mutation { x }").await;
    assert!(r["errors"][0]["message"].as_str().unwrap().contains("Schema is not configured for mutations"), "{r}");
    // GraphiQL page and health. Behind the gateway the page must post to the full prefix path.
    let (code, page) = get_raw(&s.gql_router, "/").await;
    assert_eq!(code, 200);
    assert!(page.contains("createUrl('/')"), "no prefix: post to /");
    let req = Request::get("/").header("x-forwarded-prefix", "/apps/graphql").body(Body::empty()).unwrap();
    let resp = s.gql_router.clone().oneshot(req).await.unwrap();
    let page = String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned();
    assert!(page.contains("createUrl('/apps/graphql/')"), "GraphiQL must post to /apps/graphql/");
    let (code, health) = get_json(&s.gql_router, "/health").await;
    assert_eq!(code, 200);
    assert_eq!(health["chain_id"], 7);
}

async fn get_raw(router: &axum::Router, path: &str) -> (u16, String) {
    let resp = router.clone().oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
    let code = resp.status().as_u16();
    (code, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}
