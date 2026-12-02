//! The Ephemery indexer's GraphQL endpoint as a second backend (D153), next to the JSON-RPC
//! client in `indexer.rs`, which stays the default. `POLICY_INDEXER_API=graphql` picks this
//! one; `POLICY_INDEXER_GRAPHQL_URL` overrides its URL.
//!
//! It answers through the same [`Source`] trait, in the JSON-RPC client's shapes: each
//! `idx_*` method the engine calls is turned into one GraphQL query, and the answer is
//! reshaped into what that method returns (`next_cursor`, `tx`, `token_transfers`, snake_case,
//! lower-case enums). So `activity.rs` and its tests don't know which backend answered, and
//! a method this backend can't serve is an error, never a guess.
//!
//! The transport is the JSON-RPC client's [`Http`]: same Cloudflare Access token, no
//! redirects followed, loopback-only plain HTTP. GraphQL answers HTTP 200 even for a bad
//! query, with `errors` beside a partial `data` (`{"account": null}`); any error fails the
//! whole call, so a refused query never reads as an empty history.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value, json};

use super::indexer::{Http, RpcError, Source};

pub const DEFAULT_URL: &str = "https://rpc.tanishq.fyi/apps/graphql/";

/// The JSON-RPC client's default page (`limit`, manual section 1).
const DEFAULT_LIMIT: u64 = 100;

const SYNC_STATUS: &str = "{ syncStatus { chainId indexedBlock nodeHead safeBlock \
    finalizedBlock blocksBehind backfillDone secondsSinceLastBlock \
    lastReorg { at depth forkBlock } } }";

const ACTIVITY: &str = "query Activity($address: Address!, $range: Range, \
    $direction: Direction, $kinds: [ActivityKind!], $counterparty: Address, $minValueWei: Wei, \
    $first: Int, $after: String, $order: Order) { \
  account(address: $address) { activity(range: $range, direction: $direction, kinds: $kinds, \
      counterparty: $counterparty, minValueWei: $minValueWei, first: $first, after: $after, \
      order: $order) { \
    items { __typename \
      ... on TxActivity { direction roles transaction { ...Tx } transfers { ...Xfer } } \
      ... on WithdrawalActivity { withdrawal { blockNumber index timestamp validator amountWei \
        account { address } } } } \
    pageInfo { nextCursor hasNextPage } } } } \
fragment Tx on Transaction { hash blockNumber txIndex timestamp nonce valueWei type gasUsed \
  gasPriceWei priorityFeeWei feeWei status selector from { address } to { address } \
  createdContract { address } } \
fragment Xfer on TokenTransfer { blockNumber txIndex logIndex txHash timestamp kind amount \
  nftId mint burn token { address } from { address } to { address } }";

pub struct GraphQl {
    http: Http,
}

impl GraphQl {
    /// `POLICY_INDEXER_GRAPHQL_URL` (default [`DEFAULT_URL`]) and the same access token as the
    /// JSON-RPC client (`CF_ID` and `CF_SECRET`).
    pub fn from_env() -> Result<GraphQl> {
        Ok(GraphQl {
            http: Http::from_env("POLICY_INDEXER_GRAPHQL_URL", DEFAULT_URL)?,
        })
    }

    /// One query's `data`; any entry in `errors` fails it.
    pub fn query(&self, query: &str, variables: Value) -> Result<Value> {
        let body = json!({"query": query, "variables": variables}).to_string();
        data_of(&self.http.post(&body)?)
    }
}

impl Source for GraphQl {
    fn call(&self, method: &str, params: Value) -> Result<Value> {
        let r = match method {
            "idx_syncStatus" => sync_status(&self.query(SYNC_STATUS, json!({}))?),
            // No pass-through to Geth here; the indexer's own chain ID is the same answer.
            "eth_chainId" => {
                let d = self.query("{ syncStatus { chainId } }", json!({}))?;
                let id = d["syncStatus"]["chainId"]
                    .as_u64()
                    .context("the indexer sent no chain id")?;
                Ok(json!(format!("{id:#x}")))
            }
            "idx_addressActivity" => {
                activity_variables(&params).and_then(|v| activity(&self.query(ACTIVITY, v)?))
            }
            m => Err(anyhow!(
                "{m} is not served by the GraphQL indexer backend; set POLICY_INDEXER_API=jsonrpc"
            )),
        };
        r.with_context(|| method.to_string())
    }
}

/// A GraphQL answer's `data`. The first error is kept as an [`RpcError`]: `BAD_INPUT` (a bad
/// argument) as JSON-RPC's `-32602`, anything else (a query the server refused) as `-32603`.
fn data_of(body: &str) -> Result<Value> {
    let v: Value = serde_json::from_str(body).context("the indexer's answer is not JSON")?;
    if let Some(errs) = v.get("errors").and_then(Value::as_array)
        && let Some(e) = errs.first()
    {
        let code = match e["extensions"]["code"].as_str() {
            Some("BAD_INPUT") => -32602,
            _ => -32603,
        };
        let mut message = e["message"].as_str().unwrap_or("no message").to_string();
        if errs.len() > 1 {
            message.push_str(&format!(" (and {} more)", errs.len() - 1));
        }
        return Err(RpcError { code, message }.into());
    }
    v.get("data")
        .filter(|d| d.is_object())
        .cloned()
        .context("the indexer's answer has no data")
}

/// `syncStatus` as `idx_syncStatus` returns it.
fn sync_status(d: &Value) -> Result<Value> {
    let s = d
        .get("syncStatus")
        .filter(|s| s.is_object())
        .context("no syncStatus")?;
    let reorg = match &s["lastReorg"] {
        Value::Object(r) => json!({"at": r.get("at"), "depth": r.get("depth"),
                                   "fork_block": r.get("forkBlock")}),
        _ => Value::Null,
    };
    Ok(json!({
        "chain_id": s["chainId"],
        "indexed_block": s["indexedBlock"],
        "node_head": s["nodeHead"],
        "safe_block": s["safeBlock"],
        "finalized_block": s["finalizedBlock"],
        "blocks_behind": s["blocksBehind"],
        "backfill_done": s["backfillDone"],
        "seconds_since_last_block": s["secondsSinceLastBlock"],
        "last_reorg": reorg,
    }))
}

/// An invalid-params error, as the JSON-RPC indexer would give it.
fn bad(message: impl Into<String>) -> anyhow::Error {
    RpcError {
        code: -32602,
        message: message.into(),
    }
    .into()
}

/// One of `allowed`, upper-cased, from a lower-case JSON-RPC option.
fn enum_of(key: &str, v: &Value, allowed: &[&str]) -> Result<Value> {
    let s = v.as_str().map(str::to_ascii_uppercase).unwrap_or_default();
    if allowed.contains(&s.as_str()) {
        Ok(json!(s))
    } else {
        Err(bad(format!(
            "{key}: {v} is not one of {}",
            allowed.join(", ").to_ascii_lowercase()
        )))
    }
}

fn uint(key: &str, v: &Value) -> Result<Value> {
    v.as_u64()
        .map(|n| json!(n))
        .ok_or_else(|| bad(format!("{key} must be a non-negative integer")))
}

/// `idx_addressActivity`'s `[address, options?]` as the query's variables. An option this
/// backend doesn't know is refused, never dropped.
fn activity_variables(params: &Value) -> Result<Value> {
    let address = params
        .get(0)
        .and_then(Value::as_str)
        .ok_or_else(|| bad("missing param #0 (address)"))?;
    let empty = Map::new();
    let options = match params.get(1) {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(o)) => o,
        Some(_) => return Err(bad("param #1 (options) must be an object")),
    };
    let mut vars = json!({"address": address, "first": DEFAULT_LIMIT});
    let mut range = Map::new();
    for (k, v) in options {
        match k.as_str() {
            "direction" => vars["direction"] = enum_of(k, v, &["IN", "OUT", "ANY"])?,
            "kinds" => {
                let kinds = v.as_array().ok_or_else(|| bad("kinds must be a list"))?;
                vars["kinds"] = (kinds.iter())
                    .map(|x| enum_of(k, x, &["TX", "TOKEN", "WITHDRAWAL", "CREATED"]))
                    .collect::<Result<Vec<_>>>()?
                    .into();
            }
            "order" => vars["order"] = enum_of(k, v, &["ASC", "DESC"])?,
            "counterparty" => vars["counterparty"] = v.clone(),
            "min_value_wei" => {
                vars["minValueWei"] = match v {
                    Value::String(_) => v.clone(),
                    Value::Number(n) if n.is_u64() => json!(n.to_string()),
                    _ => return Err(bad("min_value_wei must be a decimal string")),
                }
            }
            "limit" => vars["first"] = uint(k, v)?,
            "cursor" => vars["after"] = v.clone(),
            "from_block" => _ = range.insert("fromBlock".into(), uint(k, v)?),
            "to_block" => _ = range.insert("toBlock".into(), uint(k, v)?),
            "from_time" => _ = range.insert("fromTime".into(), uint(k, v)?),
            "to_time" => _ = range.insert("toTime".into(), uint(k, v)?),
            "window_secs" => _ = range.insert("windowSecs".into(), uint(k, v)?),
            other => bail!(bad(format!(
                "option {other:?} is not supported by the GraphQL backend"
            ))),
        }
    }
    if !range.is_empty() {
        vars["range"] = Value::Object(range);
    }
    Ok(vars)
}

/// `{ address }` as the address, `null` as `null`.
fn addr(v: &Value) -> Value {
    v.get("address").cloned().unwrap_or(Value::Null)
}

fn lower(v: &Value) -> Value {
    v.as_str()
        .map_or(Value::Null, |s| json!(s.to_ascii_lowercase()))
}

/// A `Transaction` as `idx_addressActivity`'s `tx`.
fn tx(t: &Value) -> Value {
    json!({
        "block": t["blockNumber"],
        "created_contract": addr(&t["createdContract"]),
        "fee_wei": t["feeWei"],
        "from": addr(&t["from"]),
        "gas_price_wei": t["gasPriceWei"],
        "gas_used": t["gasUsed"],
        "hash": t["hash"],
        "nonce": t["nonce"],
        "priority_fee_wei": t["priorityFeeWei"],
        "selector": t["selector"],
        "status": lower(&t["status"]),
        "timestamp": t["timestamp"],
        "to": addr(&t["to"]),
        "tx_index": t["txIndex"],
        "type": t["type"],
        "value_wei": t["valueWei"],
    })
}

/// A `TokenTransfer` as one of `token_transfers` (`kind` 20 or 721).
fn transfer(x: &Value) -> Value {
    let kind = match x["kind"].as_str() {
        Some("ERC20") => json!(20),
        Some("ERC721") => json!(721),
        _ => Value::Null,
    };
    json!({
        "amount": x["amount"],
        "block": x["blockNumber"],
        "burn": x["burn"],
        "from": addr(&x["from"]),
        "kind": kind,
        "log_index": x["logIndex"],
        "mint": x["mint"],
        "nft_id": x["nftId"],
        "timestamp": x["timestamp"],
        "to": addr(&x["to"]),
        "token": addr(&x["token"]),
        "tx_hash": x["txHash"],
        "tx_index": x["txIndex"],
    })
}

/// `account.activity` as `idx_addressActivity` returns it. `next_cursor` is set only while
/// there is a next page.
fn activity(d: &Value) -> Result<Value> {
    let a = d
        .pointer("/account/activity")
        .filter(|a| a.is_object())
        .context("no account.activity")?;
    let items = (a["items"].as_array().context("no activity items")?.iter())
        .map(|i| match i["__typename"].as_str() {
            Some("TxActivity") => Ok(json!({
                "direction": lower(&i["direction"]),
                "kind": "tx",
                "roles": i["roles"],
                "token_transfers": (i["transfers"].as_array().into_iter().flatten())
                    .map(transfer)
                    .collect::<Vec<_>>(),
                "tx": tx(&i["transaction"]),
            })),
            // Not compared against the JSON-RPC layout (the engine never asks for withdrawals).
            Some("WithdrawalActivity") => {
                let w = &i["withdrawal"];
                Ok(
                    json!({"direction": "in", "kind": "withdrawal", "withdrawal": {
                        "address": addr(&w["account"]),
                        "amount_wei": w["amountWei"],
                        "block": w["blockNumber"],
                        "index": w["index"],
                        "timestamp": w["timestamp"],
                        "validator": w["validator"],
                    }}),
                )
            }
            other => bail!("an activity item of unknown type {other:?}"),
        })
        .collect::<Result<Vec<_>>>()?;
    let next = (a["pageInfo"]["hasNextPage"].as_bool() == Some(true))
        .then(|| a["pageInfo"]["nextCursor"].clone())
        .filter(|c| c.is_string())
        .unwrap_or(Value::Null);
    Ok(json!({"items": items, "next_cursor": next}))
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0x09AD6a0d25129433e557d5c034041Eb9Ca68178A";

    #[test]
    fn options_become_variables() {
        let v = activity_variables(&json!([A, {"kinds": ["tx", "token"], "order": "asc",
            "from_block": 64, "limit": 1000, "cursor": "4816:0", "direction": "in",
            "min_value_wei": 5}]))
        .unwrap();
        assert_eq!(
            v,
            json!({"address": A, "kinds": ["TX", "TOKEN"], "order": "ASC",
                   "range": {"fromBlock": 64}, "first": 1000, "after": "4816:0",
                   "direction": "IN", "minValueWei": "5"})
        );
        // The JSON-RPC client's default page, and no range when none is asked for.
        assert_eq!(
            activity_variables(&json!([A])).unwrap(),
            json!({"address": A, "first": 100})
        );
    }

    #[test]
    fn bad_or_unknown_options_are_refused_as_invalid_params() {
        for p in [
            json!([]),
            json!([A, {"kinds": ["tx", "everything"]}]),
            json!([A, {"order": "sideways"}]),
            json!([A, {"from_block": -1}]),
            json!([A, {"status": "failed"}]),
            json!([A, "asc"]),
        ] {
            let e = activity_variables(&p).unwrap_err();
            assert_eq!(e.downcast_ref::<RpcError>().unwrap().code, -32602, "{p}");
        }
    }

    #[test]
    fn errors_fail_the_call_even_with_partial_data() {
        let e = data_of(
            r#"{"data":{"account":null},"errors":[{"message":"limit must be between 1 and 1000","extensions":{"code":"BAD_INPUT"}}]}"#,
        )
        .unwrap_err();
        let rpc = e.downcast_ref::<RpcError>().unwrap();
        assert_eq!(rpc.code, -32602);
        assert!(rpc.message.contains("limit must be"));
        let e = data_of(r#"{"data":null,"errors":[{"message":"Unknown field"},{"message":"x"}]}"#)
            .unwrap_err();
        let rpc = e.downcast_ref::<RpcError>().unwrap();
        assert_eq!(rpc.code, -32603);
        assert!(rpc.message.contains("and 1 more"));
        assert!(data_of(r#"{"data":null}"#).is_err());
        assert!(data_of("<html>").is_err());
        assert_eq!(
            data_of(r#"{"data":{"syncStatus":{}}}"#).unwrap(),
            json!({"syncStatus": {}})
        );
    }

    #[test]
    fn sync_status_is_reshaped() {
        let s = sync_status(
            &json!({"syncStatus": {"chainId": 39438166, "indexedBlock": 5,
            "nodeHead": 6, "safeBlock": 4, "finalizedBlock": 3, "blocksBehind": 1,
            "backfillDone": true, "secondsSinceLastBlock": 7,
            "lastReorg": {"at": 9, "depth": 2, "forkBlock": 7}}}),
        )
        .unwrap();
        assert_eq!(
            s,
            json!({"chain_id": 39438166, "indexed_block": 5, "node_head": 6, "safe_block": 4,
                   "finalized_block": 3, "blocks_behind": 1, "backfill_done": true,
                   "seconds_since_last_block": 7,
                   "last_reorg": {"at": 9, "depth": 2, "fork_block": 7}})
        );
    }

    /// The live answer for a transfer from the demo wallet, and what `idx_addressActivity`
    /// gave for the same transaction (2026-11-20).
    #[test]
    fn activity_is_reshaped_like_json_rpc() {
        let gql = json!({"account": {"activity": {
            "items": [{"__typename": "TxActivity", "direction": "OUT",
                "roles": ["sender", "token_sender"],
                "transaction": {"hash": "0x31616b4baeebf8c3930af6d54251e5e29568330dca0a5049b7ac5a11c8dccbc8",
                    "blockNumber": 4808, "txIndex": 0, "timestamp": 1795183020, "nonce": 1,
                    "valueWei": "100000000000000", "type": 2, "gasUsed": 21000,
                    "gasPriceWei": "1000007", "priorityFeeWei": "1000000",
                    "feeWei": "21000147000", "status": "SUCCESS", "selector": null,
                    "from": {"address": A},
                    "to": {"address": "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"},
                    "createdContract": null},
                "transfers": [{"blockNumber": 4808, "txIndex": 0, "logIndex": 0,
                    "txHash": "0x31616b4baeebf8c3930af6d54251e5e29568330dca0a5049b7ac5a11c8dccbc8",
                    "timestamp": 1795183020, "kind": "ERC20", "amount": "100000000000000",
                    "nftId": null, "mint": false, "burn": false,
                    "token": {"address": "0xffffFFFfFFffffffffffffffFfFFFfffFFFfFFfE"},
                    "from": {"address": A},
                    "to": {"address": "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"}}]}],
            "pageInfo": {"nextCursor": "4808:0", "hasNextPage": true}}}});
        let rpc: Value = serde_json::from_str(r#"{"items":[{"direction":"out","kind":"tx","roles":["sender","token_sender"],"token_transfers":[{"amount":"100000000000000","block":4808,"burn":false,"from":"0x09AD6a0d25129433e557d5c034041Eb9Ca68178A","kind":20,"log_index":0,"mint":false,"nft_id":null,"timestamp":1795183020,"to":"0x70997970C51812dc3A010C7d01b50e0d17dc79C8","token":"0xffffFFFfFFffffffffffffffFfFFFfffFFFfFFfE","tx_hash":"0x31616b4baeebf8c3930af6d54251e5e29568330dca0a5049b7ac5a11c8dccbc8","tx_index":0}],"tx":{"block":4808,"created_contract":null,"fee_wei":"21000147000","from":"0x09AD6a0d25129433e557d5c034041Eb9Ca68178A","gas_price_wei":"1000007","gas_used":21000,"hash":"0x31616b4baeebf8c3930af6d54251e5e29568330dca0a5049b7ac5a11c8dccbc8","nonce":1,"priority_fee_wei":"1000000","selector":null,"status":"success","timestamp":1795183020,"to":"0x70997970C51812dc3A010C7d01b50e0d17dc79C8","tx_index":0,"type":2,"value_wei":"100000000000000"}}],"next_cursor":"4808:0"}"#).unwrap();
        assert_eq!(activity(&gql).unwrap(), rpc);
    }

    #[test]
    fn the_last_page_has_no_cursor_and_unknown_items_fail() {
        let last = json!({"account": {"activity": {"items": [],
            "pageInfo": {"nextCursor": "9:0", "hasNextPage": false}}}});
        assert_eq!(activity(&last).unwrap()["next_cursor"], Value::Null);
        let odd = json!({"account": {"activity": {"items": [{"__typename": "Mystery"}],
            "pageInfo": {"nextCursor": null, "hasNextPage": false}}}});
        assert!(activity(&odd).is_err());
    }

    /// Both backends against the real indexer, compared answer for answer. Needs `CF_ID` and
    /// `CF_SECRET`: `cargo test -p policy-engine graphql_matches -- --ignored --nocapture`
    /// (`ADDR` picks the address).
    #[test]
    #[ignore]
    fn graphql_matches_json_rpc_live() {
        let (rpc, gql) = match (
            super::super::indexer::Indexer::from_env(),
            GraphQl::from_env(),
        ) {
            (Ok(r), Ok(g)) => (r, g),
            (Err(e), _) | (_, Err(e)) => return eprintln!("skipped: {e:#}"),
        };
        let a = std::env::var("ADDR").unwrap_or_else(|_| A.into());
        for opts in [
            json!({"kinds": ["tx", "token"], "order": "asc", "from_block": 0, "limit": 3}),
            json!({"limit": 5}),
            json!({"direction": "in", "limit": 2}),
        ] {
            let p = json!([a, opts]);
            let (x, y) = (
                rpc.call("idx_addressActivity", p.clone()).unwrap(),
                gql.call("idx_addressActivity", p.clone()).unwrap(),
            );
            assert_eq!(x, y, "idx_addressActivity {p}");
            // The next page through each backend's own cursor.
            if let Some(c) = x["next_cursor"].as_str() {
                let mut o = opts.clone();
                o["cursor"] = json!(c);
                let p = json!([a, o]);
                assert_eq!(
                    rpc.call("idx_addressActivity", p.clone()).unwrap(),
                    gql.call("idx_addressActivity", p.clone()).unwrap(),
                    "page 2 of {p}"
                );
            }
        }
        let (x, y) = (
            rpc.call("idx_syncStatus", json!([])).unwrap(),
            gql.call("idx_syncStatus", json!([])).unwrap(),
        );
        assert_eq!(x["chain_id"], y["chain_id"]);
        assert_eq!(
            rpc.call("eth_chainId", json!([])).unwrap(),
            gql.call("eth_chainId", json!([])).unwrap()
        );
        eprintln!("both backends agree for {a}; head {}", y["node_head"]);
    }
}
