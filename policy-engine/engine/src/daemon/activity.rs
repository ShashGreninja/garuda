//! Transfers from the Ephemery chain indexer (D145, D147). `sync` stores the transfers into
//! and out of the user's wallets in the history's `chain_transfers` table, including ones the
//! engine never sent (payments the user received, or sent from another client); `history`,
//! `insight` and `activity` read them from there. `activity` answers from the stored rows:
//! each says whether the engine's own history has it (`in_history`), and an incoming one that
//! fits an open payment request says which (`matches_request`). Nothing is marked paid, and
//! nothing here touches `transactions`, caps or pending payments.
//!
//! The indexer is a third party: its rows are data for the user, never shown as the engine's
//! own record. Names come only from the store (saved payees and wallets), and the summary
//! sentence is a fixed template, like D95's.

use std::collections::{BTreeSet, HashSet};

use alloy_primitives::{Address, U256};
use anyhow::Result;
use serde_json::{Value, json};

use super::conn::{Stop, stop};
use super::indexer::Source;
use crate::input::{fmt_eth, fmt_units};
use crate::storage::{self, ChainFilter, ChainRow, ChainTransfer};
use crate::store::Data;
use crate::types::{Network, PayeeRef};

pub const DEFAULT_LIMIT: u32 = 50;
/// More blocks behind the node than this and the answer carries a warning.
const BEHIND_WARN: u64 = 32;
/// How deep the result is searched for transfer objects.
const MAX_DEPTH: usize = 5;
/// The indexer's largest page (`limit` 1-1000, manual section 1).
const PAGE: usize = 1000;
/// Most transfers read per wallet in one sync; the next sync goes on from there.
const MAX_PER_WALLET: usize = 5000;
/// A sync starts again this many blocks below the last stored one, so a reorg's moved or
/// dropped transfers are replaced.
const REORG: u64 = 64;
/// A history read skips a wallet synced less than this long ago.
pub const FRESH_SECS: u64 = 30;
/// What `idx_addressActivity` is asked for: transfers, not staking withdrawals or creations.
const KINDS: &[&str] = &["tx", "token"];
/// EIP-7708's system address: every ETH transfer also emits an ERC-20 style `Transfer` log
/// from it, and the indexer lists that log as a token transfer next to the transaction itself.
/// It is ETH, so it merges with the `tx` item (same hash, sender, receiver and value) instead
/// of being stored a second time as an unknown token.
pub const NATIVE_LOG: Address = Address::new([
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xfe,
]);

/// `activity` as parsed: which wallets (empty = all), `in`/`out`/`all`, one counterparty,
/// only the transfers the engine's history lacks, from when, and how many rows.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub wallets: Vec<String>,
    pub direction: String,
    pub counterparty: Option<PayeeRef>,
    pub unsynced: bool,
    /// `7d`, `24h`, `30m`, `2w` or `YYYY-MM-DD` (UTC midnight).
    pub since: Option<String>,
    pub limit: u32,
}

/// `since` as unix seconds: a span back from `now` (`7d`, `24h`, `30m`, `2w`) or a UTC date
/// (`YYYY-MM-DD`, also `YYYY-MM` and `YYYY`), read as `query log`'s `--since` reads it.
pub fn since_secs(s: &str, now: u64) -> anyhow::Result<u64> {
    let t = crate::log::parse_when(s, false, now as i64)
        .map_err(|e| anyhow::anyhow!("since: {e:#}"))?;
    Ok(t.max(0) as u64)
}

/// One transfer the indexer reported.
#[derive(Debug, Clone, PartialEq)]
struct Transfer {
    hash: String,
    from: Address,
    to: Option<Address>,
    value: U256,
    block: Option<u64>,
    time: Option<u64>,
    /// An ERC-20 transfer's token; `None` is ETH.
    token: Option<Address>,
    symbol: Option<String>,
    decimals: Option<u8>,
    failed: bool,
}

fn field<'a>(o: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| o.get(*k).filter(|v| !v.is_null()))
}

fn u64_of(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => match s.strip_prefix("0x") {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => s.trim().parse().ok(),
        },
        _ => None,
    }
}

/// Wei from a hex or decimal integer, or ETH when it has a decimal point.
fn wei_of(v: &Value) -> Option<U256> {
    match v {
        // serde_json reads an integer over u64 (about 18.4 ETH in wei) as f64. Its 53-bit
        // mantissa keeps the amount to 1 part in 10^16 (a few thousand wei on 25 ETH), far
        // better than dropping it; the indexer's documented form is a string, which is exact.
        Value::Number(n) => n.as_u64().map(U256::from).or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && *f >= 0.0 && f.fract() == 0.0)
                .map(|f| U256::from(f as u128))
        }),
        Value::String(s) => {
            let s = s.trim();
            if let Some(h) = s.strip_prefix("0x") {
                U256::from_str_radix(h, 16).ok()
            } else if s.contains('.') {
                crate::input::eth(s).ok()
            } else {
                U256::from_str_radix(s, 10).ok()
            }
        }
        _ => None,
    }
}

fn addr_of(v: &Value) -> Option<Address> {
    v.as_str().and_then(|s| s.trim().parse().ok())
}

fn hash_of(v: &Value) -> Option<String> {
    let s = v.as_str()?.trim().to_ascii_lowercase();
    (s.len() == 66 && s.starts_with("0x") && s[2..].bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(s)
}

/// One object as a transfer, if it has a transaction hash and a sender. An NFT (ERC-721)
/// transfer is none: it moves no amount, and stored it would read as 0 of a token.
fn transfer(o: &serde_json::Map<String, Value>, token_list: bool) -> Option<Transfer> {
    let kind = field(o, &["kind"]);
    if kind.and_then(u64_of) == Some(721)
        || kind
            .and_then(Value::as_str)
            .is_some_and(|k| k.contains("721"))
        || field(o, &["nft_id", "nftId", "token_id", "tokenId"]).is_some()
    {
        return None;
    }
    let hash = field(
        o,
        &[
            "hash",
            "tx_hash",
            "txHash",
            "transaction_hash",
            "transactionHash",
        ],
    )
    .and_then(hash_of)?;
    let from = field(o, &["from", "from_address", "fromAddress", "sender"]).and_then(addr_of)?;
    let to = field(o, &["to", "to_address", "toAddress", "recipient"]).and_then(addr_of);
    let token = field(o, &["token", "token_address", "tokenAddress"]).and_then(addr_of);
    // An item that says it is a token transfer (`"kind": "token"` in `idx_addressActivity`'s
    // mixed list) is one wherever it sits.
    let token_list = token_list
        || field(o, &["kind", "type"])
            .and_then(Value::as_str)
            .is_some_and(|k| k.to_ascii_lowercase().contains("token"));
    let token = token.or_else(|| {
        // In a list of token transfers, the contract is the token.
        token_list
            .then(|| field(o, &["contract", "contract_address", "address"]).and_then(addr_of))
            .flatten()
    });
    // An EIP-7708 log of an ETH transfer: ETH, not a token (and no symbol or decimals).
    let native = token == Some(NATIVE_LOG);
    let token = token.filter(|_| !native);
    let value = field(
        o,
        &[
            "value",
            "value_wei",
            "valueWei",
            "amount",
            "amount_wei",
            "amountWei",
        ],
    )
    .and_then(wei_of)
    .unwrap_or_default();
    let failed = match field(o, &["status", "success"]) {
        Some(Value::Bool(b)) => !b,
        Some(v) => {
            matches!(
                v.as_str().map(str::to_ascii_lowercase).as_deref(),
                Some("0" | "0x0" | "failed" | "reverted" | "fail")
            ) || v.as_u64() == Some(0)
        }
        None => false,
    };
    Some(Transfer {
        hash,
        from,
        to,
        value,
        block: field(o, &["block", "block_number", "blockNumber"]).and_then(u64_of),
        time: field(
            o,
            &[
                "timestamp",
                "time",
                "block_time",
                "blockTime",
                "block_timestamp",
                "ts",
            ],
        )
        .and_then(u64_of),
        token,
        symbol: field(o, &["symbol", "token_symbol", "tokenSymbol"])
            .filter(|_| !native)
            .and_then(Value::as_str)
            .filter(|s| s.len() <= 11 && s.chars().all(|c| c.is_ascii_alphanumeric()))
            // Anyone can deploy a token called ETH; its transfers must never read as ETH.
            .filter(|s| !s.eq_ignore_ascii_case("ETH"))
            .map(str::to_string),
        decimals: field(o, &["decimals", "token_decimals", "tokenDecimals"])
            .filter(|_| !native)
            .and_then(u64_of)
            .and_then(|d| u8::try_from(d).ok())
            // `fmt_units` handles at most 19 decimals; more is no token anyone uses.
            .filter(|d| *d <= 18),
        failed,
    })
}

/// Every transfer object in an indexer result, whatever its layout: a list, or an object
/// whose lists (`txs`, `token_transfers`, ...) hold them.
fn transfers(v: &Value) -> Vec<Transfer> {
    fn walk(v: &Value, token_list: bool, depth: usize, out: &mut Vec<Transfer>) {
        if depth > MAX_DEPTH {
            return;
        }
        match v {
            Value::Array(a) => a.iter().for_each(|x| walk(x, token_list, depth + 1, out)),
            Value::Object(o) => match transfer(o, token_list) {
                Some(t) => out.push(t),
                None => {
                    for (k, x) in o {
                        let token = token_list || k.to_ascii_lowercase().contains("token");
                        walk(x, token, depth + 1, out);
                    }
                }
            },
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, false, 0, &mut out);
    out
}

/// What `idx_syncStatus` says, for the answer.
fn status_of(v: &Value) -> Value {
    let n = |k: &str| v.get(k).and_then(u64_of);
    json!({
        "indexed_block": n("indexed_block"),
        "node_head": n("node_head"),
        "blocks_behind": n("blocks_behind"),
        "finalized_block": n("finalized_block"),
    })
}

/// A name the store gives `a`: a saved payee, or one of the user's wallets.
pub fn name_of(data: &Data, a: Address) -> Option<String> {
    (data.payees.iter().find(|p| p.address == a))
        .map(|p| p.name.clone())
        .or_else(|| {
            (data.payers.iter().find(|p| p.address == a))
                .map(|p| format!("{} (your wallet)", p.name))
        })
}

/// Every name the store gives an address, saved payees first: what `counterparty_name` holds.
pub fn known_names(data: &Data) -> Vec<(Address, String)> {
    (data.payees.iter().map(|p| (p.address, p.name.clone())))
        .chain(data.payers.iter().map(|p| (p.address, p.name.clone())))
        .collect()
}

/// A stored amount for a sentence: ETH, a token with known decimals, or raw units.
pub fn amount_text(r: &ChainRow) -> String {
    let v = U256::from_str_radix(&r.amount_atomic, 10).unwrap_or_default();
    if r.token_address.is_empty() {
        return format!("{} ETH", fmt_eth(v));
    }
    match r.token_decimals {
        Some(d @ 0..=18) => format!("{} {}", fmt_units(v, d as usize), r.asset),
        _ => format!("{v} units of {} ({})", r.asset, r.token_address),
    }
}

/// Who the other side of `r` is: a stored name, the address, or a contract creation.
pub fn other_name(data: &Data, r: &ChainRow) -> (Option<String>, String) {
    let name = (r.counterparty_address.parse().ok()).and_then(|a| name_of(data, a));
    let shown = match (&name, r.counterparty_address.is_empty()) {
        (Some(n), _) => n.clone(),
        (None, false) => r.counterparty_address.clone(),
        (None, true) => "a new contract".into(),
    };
    (name, shown)
}

/// The transfer in one sentence, from a fixed template.
pub fn summary(data: &Data, r: &ChainRow) -> String {
    let (_, who) = other_name(data, r);
    let (amt, w) = (amount_text(r), &r.wallet_name);
    let mut s = match r.direction.as_str() {
        "in" => format!("Received {amt} from {who} into {w}"),
        "out" => format!("Sent {amt} to {who} from {w}"),
        _ => format!("{w} sent {amt} to itself"),
    };
    if r.failed {
        s.push_str(" (failed on chain)");
    }
    s.push_str(if r.in_history {
        "."
    } else {
        ". Not in the engine's history."
    });
    s
}

/// What one wallet's fetch got, and which stored rows it may replace.
struct Fetched {
    transfers: Vec<Transfer>,
    /// The indexer has more than was read.
    more: bool,
    /// The transfers are every one from `from` up to where the walk stopped, so the stored
    /// rows in that range may be replaced. False for the `-32602` fallback: one page of the
    /// newest, which says nothing about the blocks it doesn't reach.
    contiguous: bool,
}

/// `address`'s transfers from block `from` up, oldest first, following `next_cursor`, at most
/// [`MAX_PER_WALLET`]. An indexer that refuses the options object (`-32602`, an older
/// deployment) is asked once with the address alone: that answer is one page with the
/// indexer's defaults (newest first, 100 rows), so it is `more` and not `contiguous`.
fn fetch_from(ix: &dyn Source, address: &str, from: u64) -> anyhow::Result<Fetched> {
    let options = json!({"kinds": KINDS, "order": "asc", "from_block": from});
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut o = options.clone();
        o["limit"] = json!((MAX_PER_WALLET - out.len()).clamp(1, PAGE));
        if let Some(c) = &cursor {
            o["cursor"] = json!(c);
        }
        let page = match ix.call("idx_addressActivity", json!([address, o])) {
            Ok(p) => p,
            Err(e)
                if cursor.is_none()
                    && e.downcast_ref::<super::indexer::RpcError>()
                        .is_some_and(|r| r.code == -32602) =>
            {
                let all = ix.call("idx_addressActivity", json!([address]))?;
                let found = transfers(&all)
                    .into_iter()
                    .filter(|t| t.block.is_none_or(|b| b >= from))
                    .collect();
                return Ok(Fetched {
                    transfers: found,
                    more: true,
                    contiguous: false,
                });
            }
            Err(e) => return Err(e),
        };
        let got = transfers(&page);
        let next = page
            .get("next_cursor")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .map(str::to_string);
        // A page that brings nothing new or repeats its cursor ends the walk.
        let stuck = got.is_empty() || next == cursor;
        out.extend(got);
        let more = match next {
            Some(c) if !stuck && out.len() < MAX_PER_WALLET => {
                cursor = Some(c);
                continue;
            }
            Some(_) => true,
            None => false,
        };
        return Ok(Fetched {
            transfers: out,
            more,
            contiguous: true,
        });
    }
}

/// What a sync did: the indexer's status, one entry per wallet, and whether any wallet has
/// more than one sync could read.
pub struct Synced {
    pub status: Value,
    pub wallets: Vec<Value>,
    pub more: bool,
}

/// Checks that the indexer is on `net`'s chain, then stores each wallet's transfers from a
/// little below the last stored block on. `fresh`: skip a wallet synced in the last
/// [`FRESH_SECS`] (history reads ask often; `activity` always syncs).
pub fn sync(
    ix: &dyn Source,
    net: &Network,
    data: &Data,
    wallets: &[(String, Address)],
    db_path: &std::path::Path,
    fresh: bool,
) -> anyhow::Result<Synced> {
    let now = crate::store::now();
    let key = |addr: &Address| format!("indexer_synced:{}:{addr:#x}", net.chain_id);
    let fresh_at = |last: Option<String>| {
        last.and_then(|t| t.parse::<u64>().ok())
            .is_some_and(|t| t + FRESH_SECS > now)
    };
    // A history read asks often, and the indexer is up to two HTTPS calls of up to 20 s each:
    // when every wallet was synced in the last FRESH_SECS, answer without asking it. A
    // history that can't be read yet (none so far) isn't fresh.
    if fresh
        && let Ok(synced) = storage::Reader::open(db_path)
            .and_then(|r| r.meta_like(&format!("indexer_synced:{}:", net.chain_id)))
        && wallets.iter().all(|(_, a)| {
            let k = key(a);
            fresh_at(synced.iter().find(|(x, _)| *x == k).map(|(_, t)| t.clone()))
        })
    {
        return Ok(Synced {
            status: Value::Null,
            wallets: (wallets.iter())
                .map(|(name, addr)| json!({"name": name, "address": addr, "skipped": true}))
                .collect(),
            more: false,
        });
    }
    let raw = ix.call("idx_syncStatus", json!([]))?;
    // The indexer must be on the chain the engine is on: after an Ephemery reset one of them
    // may still be on the old iteration, and its rows would be for another chain.
    // `idx_syncStatus` carries `chain_id`; an older indexer without it is asked through Geth.
    let chain = match raw.get("chain_id").filter(|v| !v.is_null()) {
        Some(id) => id.clone(),
        None => ix.call("eth_chainId", json!([]))?,
    };
    match u64_of(&chain) {
        Some(id) if id == net.chain_id => {}
        Some(id) => anyhow::bail!(
            "the indexer is on chain {id}, the engine on {}: one of them hasn't caught up with an Ephemery reset",
            net.chain_id
        ),
        None => anyhow::bail!("the indexer sent no chain id"),
    }
    let mut w = storage::Writer::open(db_path)?;
    let names = known_names(data);
    let mut done = Vec::new();
    let mut more_anywhere = false;
    for (name, addr) in wallets {
        let key = key(addr);
        if fresh && fresh_at(w.meta(&key)?) {
            done.push(json!({"name": name, "address": addr, "skipped": true}));
            continue;
        }
        // Resume below the highest block a contiguous walk reached, not the highest stored:
        // a fallback page stores the newest transfers and leaves a gap below them.
        let through_key = format!("indexer_through:{}:{addr:#x}", net.chain_id);
        let from = (w.meta(&through_key)?)
            .and_then(|b| b.parse::<u64>().ok())
            .map_or(0, |b| b.saturating_sub(REORG));
        let Fetched {
            transfers: found,
            more,
            contiguous,
        } = fetch_from(ix, &format!("{addr:#x}"), from)?;
        more_anywhere |= more;
        let through = (found.iter())
            .filter_map(|t| t.block)
            .max()
            .filter(|_| contiguous);
        let mut seen = BTreeSet::new();
        let rows: Vec<ChainTransfer> = found
            .into_iter()
            .filter_map(|t| {
                let direction = storage::direction_of(*addr, t.from, t.to)?;
                seen.insert((t.hash.clone(), t.token, t.from, t.to, t.value))
                    .then(|| ChainTransfer {
                        wallet_name: name.clone(),
                        wallet_address: *addr,
                        direction,
                        asset: match t.token {
                            None => "ETH".into(),
                            Some(_) => t.symbol.clone().unwrap_or_else(|| "token".into()),
                        },
                        counterparty_name: storage::counterparty_of(direction, t.from, t.to)
                            .and_then(|a| names.iter().find(|(x, _)| *x == a))
                            .map(|(_, n)| n.clone()),
                        tx_hash: t.hash,
                        from: t.from,
                        to: t.to,
                        token: t.token,
                        token_decimals: t.decimals,
                        amount: t.value,
                        block: t.block,
                        time: t.time,
                        failed: t.failed,
                    })
            })
            .collect();
        // The stored rows to replace: from `from` to the head when the walk reached it, else
        // only through the highest block fetched. With no block to bound it (an empty page
        // that still had a cursor, or every item dropped) or a fallback page, nothing is
        // deleted, only added: what wasn't fetched stays.
        let range = if !contiguous {
            None
        } else if !more {
            Some((from, None))
        } else {
            rows.iter()
                .filter_map(|r| r.block)
                .max()
                .map(|to| (from, Some(to)))
        };
        w.replace_chain_transfers(net.chain_id, *addr, range, &rows)?;
        if let Some(b) = through {
            w.set_meta(&through_key, &b.to_string())?;
        }
        w.set_meta(&key, &now.to_string())?;
        done.push(json!({"name": name, "address": addr, "from_block": from,
            "stored": rows.len(), "more": more}));
    }
    Ok(Synced {
        status: status_of(&raw),
        wallets: done,
        more: more_anywhere,
    })
}

/// Refuses `activity` off Ephemery, the only network the indexer serves. Checked before
/// connecting, so a missing indexer token isn't the reason given on another network.
pub fn on_ephemery(net: &Network) -> Result<(), Stop> {
    if net.name == "ephemery" {
        return Ok(());
    }
    Err(Stop {
        code: "unsupported",
        message: format!(
            "chain activity comes from the Ephemery indexer; the active network is {}. Switch with `network ephemery`",
            net.name
        ),
        data: json!({"intent": "activity"}),
    })
}

/// The answer to `activity` on `net`: a sync from `ix`, then the stored rows that match.
pub fn answer(
    ix: &dyn Source,
    net: &Network,
    data: &Data,
    db_path: &std::path::Path,
    ask: &Ask,
) -> Result<Value, Stop> {
    on_ephemery(net)?;
    let from_time = (ask.since.as_deref())
        .map(|s| since_secs(s, crate::store::now()))
        .transpose()
        .map_err(|e| stop("bad_request", format!("{e:#}")))?;
    let wallets: Vec<(String, Address)> = if ask.wallets.is_empty() {
        data.payers
            .iter()
            .map(|p| (p.name.clone(), p.address))
            .collect()
    } else {
        (ask.wallets.iter())
            .map(|w| {
                (data.payers.iter().find(|p| &p.name == w))
                    .map(|p| (p.name.clone(), p.address))
                    .ok_or_else(|| stop("unknown_payer", format!("no wallet called \"{w}\"")))
            })
            .collect::<Result<_, _>>()?
    };
    if wallets.is_empty() {
        return Err(stop(
            "unknown_payer",
            "no wallets yet; add one: add wallet <name> <keystore file>",
        ));
    }
    let counterparty = match &ask.counterparty {
        None => None,
        Some(PayeeRef::Address(a)) => Some(*a),
        Some(PayeeRef::Name(n)) => Some(
            (data.payees.iter().find(|p| &p.name == n))
                .map(|p| p.address)
                .or_else(|| (data.payers.iter().find(|p| &p.name == n)).map(|p| p.address))
                .ok_or_else(|| stop("unknown_payee", format!("no payee called \"{n}\"")))?,
        ),
        // Ephemery has no ENS: only a payee saved from that name (on Sepolia) matches.
        Some(PayeeRef::Ens(n)) => Some(
            data.payee_by_ens(n)
                .map(|p| p.address)
                .ok_or_else(|| stop("unknown_payee", format!("no payee was saved from {n}")))?,
        ),
    };

    let synced = sync(ix, net, data, &wallets, db_path, false)
        .map_err(|e| stop("indexer_unavailable", format!("{e:#}")))?;
    let finalized = synced.status["finalized_block"].as_u64();
    let reader =
        storage::Reader::open(db_path).map_err(|e| stop("engine_error", format!("{e:#}")))?;
    let db = |e: anyhow::Error| stop("engine_error", format!("{e:#}"));
    let limit = match ask.limit {
        0 => DEFAULT_LIMIT,
        n => n.min(crate::input::MAX_ACTIVITY),
    };
    let addrs: Vec<Address> = wallets.iter().map(|w| w.1).collect();
    let filter = ChainFilter {
        chain_id: net.chain_id,
        wallets: addrs.clone(),
        direction: matches!(ask.direction.as_str(), "in" | "out").then(|| ask.direction.clone()),
        counterparty,
        since: from_time.map(|t| t as i64),
        until: None,
        failed: None,
        unsynced: ask.unsynced,
        limit: limit + 1,
    };
    let mut rows = reader.chain_transfers(&filter).map_err(db)?;
    let truncated = rows.len() > limit as usize || synced.more;
    rows.truncate(limit as usize);
    let unsynced = reader
        .count_chain_transfers(&ChainFilter {
            unsynced: true,
            ..filter.clone()
        })
        .map_err(db)?;

    // Each open request takes the first incoming ETH transfer that fits it (same receiving
    // wallet, sender and amount, not failed, not before the request), oldest request first.
    let mut open = reader
        .payment_requests(net.chain_id, Some("pending"))
        .map_err(db)?;
    open.sort_by_key(|r| r.id);
    let mut fits: std::collections::HashMap<String, i64> = Default::default();
    let mut matched = Vec::new();
    let mut used = HashSet::new();
    for r in open {
        let (Ok(to), Ok(from), Ok(wei)) = (
            r.to_address.parse::<Address>(),
            r.counterparty_address.parse::<Address>(),
            U256::from_str_radix(&r.amount_wei, 10),
        ) else {
            continue;
        };
        // A token request's amount is in the token's units (D188): never an ETH transfer's.
        if r.asset.is_some() || !addrs.contains(&to) {
            continue;
        }
        let mut cands = reader
            .chain_transfers(&ChainFilter {
                chain_id: net.chain_id,
                wallets: vec![to],
                direction: Some("in".into()),
                counterparty: Some(from),
                limit: 1000,
                ..Default::default()
            })
            .map_err(db)?;
        cands.reverse();
        if let Some(c) = cands.into_iter().find(|c| {
            c.token_address.is_empty()
                && !c.failed
                && c.amount_atomic == wei.to_string()
                && c.block_time.is_none_or(|t| t >= r.created_at)
                && !used.contains(&c.tx_hash)
        }) {
            used.insert(c.tx_hash.clone());
            fits.insert(c.tx_hash.clone(), r.id);
            matched.push(json!({"id": r.id, "tx_hash": c.tx_hash}));
        }
    }

    let out: Vec<Value> = rows
        .iter()
        .map(|r| {
            let (other_name, _) = other_name(data, r);
            let request = (r.direction == "in").then(|| fits.get(&r.tx_hash).copied()).flatten();
            let mut summary = summary(data, r);
            if let Some(id) = request {
                summary.push_str(&format!(" It fits open payment request #{id}."));
            }
            json!({
                "wallet": r.wallet_name,
                "direction": r.direction,
                "tx_hash": r.tx_hash,
                "block": r.block_number,
                "time": r.block_time,
                "from": r.from_address,
                "to": (!r.to_address.is_empty()).then_some(&r.to_address),
                "counterparty": (!r.counterparty_address.is_empty()).then_some(&r.counterparty_address),
                "counterparty_name": other_name,
                "asset": r.asset,
                "token": (!r.token_address.is_empty()).then_some(&r.token_address),
                "amount_atomic": r.amount_atomic,
                "amount_eth": r.token_address.is_empty()
                    .then(|| fmt_eth(U256::from_str_radix(&r.amount_atomic, 10).unwrap_or_default())),
                "failed": r.failed,
                "final": matches!((r.block_number, finalized), (Some(b), Some(f)) if b as u64 <= f),
                "in_history": r.in_history,
                "matches_request": request,
                "summary": summary,
            })
        })
        .collect();
    let warning = synced.status["blocks_behind"]
        .as_u64()
        .filter(|b| *b > BEHIND_WARN)
        .map(|b| {
            format!(
                "the indexer is {b} blocks behind its node; the newest transfers may be missing"
            )
        });
    Ok(json!({
        "network": net.name,
        "chain_id": net.chain_id,
        "source": "indexer",
        "indexer": synced.status,
        "warning": warning,
        "wallets": synced.wallets,
        "rows": out,
        "unsynced": unsynced,
        "requests_matched": matched,
        "truncated": truncated,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Payee, Payer};
    use std::cell::RefCell;
    use std::path::PathBuf;

    const SAVINGS: &str = "0x1111111111111111111111111111111111111111";
    const RAHUL: &str = "0x2222222222222222222222222222222222222222";
    const STRANGER: &str = "0x3333333333333333333333333333333333333333";
    const ID: u64 = 39_438_165;

    fn h(n: u8) -> String {
        format!("0x{}", format!("{n:02x}").repeat(32))
    }

    /// An indexer: `idx_syncStatus` with its chain ID, and `idx_addressActivity` answering
    /// from `items` (filtered by `from_block`, paged by `cursor` = an offset).
    struct Fake {
        chain: u64,
        items: RefCell<Vec<Value>>,
        page: usize,
        old: bool,
        calls: RefCell<Vec<Value>>,
        /// Every method called, in order: what a sync costs in round trips.
        methods: RefCell<Vec<String>>,
        /// Answer every page with no items and a `next_cursor` (an indexer mid-reindex).
        empty_with_cursor: bool,
    }

    impl Source for Fake {
        fn call(&self, method: &str, params: Value) -> Result<Value> {
            self.methods.borrow_mut().push(method.to_string());
            match method {
                "idx_syncStatus" => Ok(json!({"chain_id": self.chain, "indexed_block": 100,
                    "blocks_behind": 0, "finalized_block": 90})),
                "idx_addressActivity" => {
                    self.calls.borrow_mut().push(params.clone());
                    let p = params.as_array().unwrap();
                    if self.old && p.len() > 1 {
                        return Err(super::super::indexer::RpcError {
                            code: -32602,
                            message: "too many params".into(),
                        }
                        .into());
                    }
                    if self.empty_with_cursor {
                        return Ok(json!({"items": [], "next_cursor": "later"}));
                    }
                    let from = p.get(1).and_then(|o| o["from_block"].as_u64()).unwrap_or(0);
                    let all: Vec<Value> = (self.items.borrow().iter())
                        .filter(|i| {
                            let b = &i["block"];
                            let b = if b.is_null() { &i["block_number"] } else { b };
                            b.as_u64().unwrap_or(0) >= from
                        })
                        .cloned()
                        .collect();
                    let at = p
                        .get(1)
                        .and_then(|o| o["cursor"].as_str())
                        .map_or(0, |c| c.parse().unwrap());
                    let end = (at + self.page).min(all.len());
                    let next = (end < all.len()).then(|| end.to_string());
                    Ok(json!({"items": all[at..end], "next_cursor": next}))
                }
                m => anyhow::bail!("unexpected {m}"),
            }
        }
    }

    fn item(n: u8, from: &str, to: &str, wei: &str, block: u64) -> Value {
        json!({"hash": h(n), "from": from, "to": to, "value": wei, "block": block,
               "timestamp": 1_900_000_000u64 + block})
    }

    /// Two received (one from a saved payee, one from a stranger), one sent, and a token
    /// received, in assorted spellings.
    fn items() -> Vec<Value> {
        vec![
            item(1, RAHUL, SAVINGS, "0x16345785d8a0000", 80),
            json!({"tx_hash": h(2), "from_address": STRANGER, "to_address": SAVINGS,
                   "value_wei": "250000000000000000", "block_number": 91}),
            item(3, SAVINGS, RAHUL, "0xde0b6b3a7640000", 95),
            json!({"tx_hash": h(4), "token": STRANGER, "from": RAHUL, "to": SAVINGS,
                   "value": "5000000", "symbol": "USDC", "decimals": 6, "block": 96}),
        ]
    }

    fn fake(items: Vec<Value>) -> Fake {
        Fake {
            chain: ID,
            items: RefCell::new(items),
            page: 1000,
            old: false,
            calls: RefCell::new(vec![]),
            methods: RefCell::new(vec![]),
            empty_with_cursor: false,
        }
    }

    fn data() -> Data {
        let mut d = Data::default();
        d.payers.push(Payer {
            name: "savings".into(),
            address: SAVINGS.parse().unwrap(),
            account: "savings".into(),
            locked: false,
            ledger: None,
        });
        d.payees.push(Payee {
            name: "rahul".into(),
            address: RAHUL.parse().unwrap(),
            tx_cap_wei: None,
            weekly_cap_wei: None,
            ens: None,
            retiring: None,
            token_caps: Default::default(),
        });
        d
    }

    fn net(name: &'static str) -> Network {
        Network {
            name,
            chain_id: ID,
            rpc_url: String::new(),
        }
    }

    fn ask() -> Ask {
        Ask {
            wallets: vec![],
            direction: "all".into(),
            counterparty: None,
            unsynced: false,
            since: None,
            limit: 0,
        }
    }

    /// A fresh history database in its own directory, removed on drop.
    struct Db(PathBuf);
    impl Db {
        fn new(tag: &str) -> Db {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("pe-act-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Db(dir)
        }
        fn path(&self) -> PathBuf {
            self.0.join("history.db")
        }
    }
    impl Drop for Db {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn stored(db: &Db) -> Vec<ChainRow> {
        storage::Reader::open(&db.path())
            .unwrap()
            .chain_transfers(&ChainFilter {
                chain_id: ID,
                limit: 1000,
                ..Default::default()
            })
            .unwrap()
    }

    fn wallets() -> Vec<(String, Address)> {
        vec![("savings".into(), SAVINGS.parse().unwrap())]
    }

    #[test]
    fn every_layout_is_stored_and_named_from_the_store_only() {
        let db = Db::new("layout");
        let ix = fake(items());
        let v = answer(&ix, &net("ephemery"), &data(), &db.path(), &ask()).unwrap();
        let rows = v["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        // Newest first.
        assert_eq!(rows[0]["tx_hash"], h(4));
        assert_eq!(
            rows[0]["summary"],
            "Received 5 USDC from rahul into savings. Not in the engine's history."
        );
        assert_eq!(rows[1]["direction"], "out");
        assert_eq!(
            rows[1]["summary"],
            "Sent 1 ETH to rahul from savings. Not in the engine's history."
        );
        assert_eq!(rows[1]["final"], false);
        let stranger = rows.iter().find(|r| r["tx_hash"] == h(2)).unwrap();
        assert_eq!(stranger["counterparty_name"], Value::Null);
        assert_eq!(stranger["amount_eth"], "0.25");
        assert_eq!(stranger["block"], 91);
        let first = rows.iter().find(|r| r["tx_hash"] == h(1)).unwrap();
        assert_eq!(first["final"], true);
        assert_eq!(v["unsynced"], 4);
        // They are in the database now, and the wallet's address went out lowercase.
        assert_eq!(stored(&db).len(), 4);
        let calls = ix.calls.borrow();
        assert_eq!(calls[0][0], SAVINGS.to_lowercase());
        assert_eq!(calls[0][1]["kinds"], json!(["tx", "token"]));
        assert_eq!(calls[0][1]["order"], "asc");
        assert_eq!(calls[0][1]["from_block"], 0);
    }

    #[test]
    fn a_sync_resumes_below_the_last_block_and_replaces_a_reorg() {
        let db = Db::new("resume");
        let ix = fake(items());
        sync(
            &ix,
            &net("ephemery"),
            &data(),
            &wallets(),
            &db.path(),
            false,
        )
        .unwrap();
        assert_eq!(stored(&db).len(), 4);
        // A reorg drops h(3) at block 95 and a new transfer lands at 120.
        ix.items.borrow_mut().retain(|i| i["hash"] != h(3));
        ix.items
            .borrow_mut()
            .push(item(5, STRANGER, SAVINGS, "7", 120));
        sync(
            &ix,
            &net("ephemery"),
            &data(),
            &wallets(),
            &db.path(),
            false,
        )
        .unwrap();
        // The second sync asked from 96 - 64 = 32.
        assert_eq!(ix.calls.borrow()[1][1]["from_block"], 32);
        let hashes: BTreeSet<String> = stored(&db).into_iter().map(|r| r.tx_hash).collect();
        assert!(!hashes.contains(&h(3)), "the reorged transfer is gone");
        assert!(hashes.contains(&h(5)) && hashes.contains(&h(1)) && hashes.contains(&h(2)));
        assert_eq!(hashes.len(), 4);
    }

    #[test]
    fn a_fresh_sync_is_skipped_for_history_reads() {
        let db = Db::new("fresh");
        let ix = fake(items());
        sync(&ix, &net("ephemery"), &data(), &wallets(), &db.path(), true).unwrap();
        let before = ix.methods.borrow().len();
        let s = sync(&ix, &net("ephemery"), &data(), &wallets(), &db.path(), true).unwrap();
        assert_eq!(s.wallets[0]["skipped"], true);
        assert_eq!(ix.calls.borrow().len(), 1);
        // Every wallet is fresh: no `idx_syncStatus`, no `eth_chainId`, no call at all.
        assert_eq!(
            ix.methods.borrow().len(),
            before,
            "{:?}",
            ix.methods.borrow()
        );
    }

    #[test]
    fn pages_are_followed() {
        let db = Db::new("pages");
        let mut ix = fake(items());
        ix.page = 1;
        let v = answer(&ix, &net("ephemery"), &data(), &db.path(), &ask()).unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), 4);
        assert_eq!(ix.calls.borrow().len(), 4);
        assert_eq!(ix.calls.borrow()[1][1]["cursor"], "1");
    }

    #[test]
    fn filters_direction_counterparty_since_and_limit() {
        let db = Db::new("filters");
        let ix = fake(items());
        let mut a = ask();
        a.direction = "in".into();
        a.counterparty = Some(PayeeRef::Name("rahul".into()));
        let v = answer(&ix, &net("ephemery"), &data(), &db.path(), &a).unwrap();
        let hashes: Vec<_> = (v["rows"].as_array().unwrap().iter())
            .map(|r| r["tx_hash"].clone())
            .collect();
        assert_eq!(hashes, vec![json!(h(4)), json!(h(1))]);
        a.limit = 1;
        let v = answer(&ix, &net("ephemery"), &data(), &db.path(), &a).unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), 1);
        assert_eq!(v["truncated"], true);
        let mut a = ask();
        a.since = Some("1970-01-01".into());
        a.direction = "out".into();
        let v = answer(&ix, &net("ephemery"), &data(), &db.path(), &a).unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn only_ephemery_and_only_the_same_chain() {
        let db = Db::new("chain");
        let ix = fake(items());
        let e = answer(&ix, &net("sepolia"), &data(), &db.path(), &ask()).unwrap_err();
        assert_eq!(e.code, "unsupported");
        let mut ix = fake(items());
        ix.chain = ID + 1;
        let e = answer(&ix, &net("ephemery"), &data(), &db.path(), &ask()).unwrap_err();
        assert_eq!(e.code, "indexer_unavailable");
        assert!(e.message.contains("Ephemery reset"));
        assert!(storage::Reader::open(&db.path()).is_err() || stored(&db).is_empty());
    }

    #[test]
    fn unknown_names_are_refused() {
        let db = Db::new("names");
        let ix = fake(items());
        let mut a = ask();
        a.wallets = vec!["nope".into()];
        assert_eq!(
            answer(&ix, &net("ephemery"), &data(), &db.path(), &a)
                .unwrap_err()
                .code,
            "unknown_payer"
        );
        let mut a = ask();
        a.counterparty = Some(PayeeRef::Name("nobody".into()));
        assert_eq!(
            answer(&ix, &net("ephemery"), &data(), &db.path(), &a)
                .unwrap_err()
                .code,
            "unknown_payee"
        );
    }

    /// An empty page that still has a cursor is `more` with no block to bound the range, as
    /// is a page whose every item is dropped (neither side is the wallet): the stored rows
    /// stay (they used to be deleted from `from` up).
    // regression: D150
    #[test]
    fn an_empty_page_with_a_cursor_deletes_nothing() {
        let db = Db::new("empty-cursor");
        let mut ix = fake(items());
        sync(
            &ix,
            &net("ephemery"),
            &data(),
            &wallets(),
            &db.path(),
            false,
        )
        .unwrap();
        assert_eq!(stored(&db).len(), 4);
        ix.empty_with_cursor = true;
        let s = sync(
            &ix,
            &net("ephemery"),
            &data(),
            &wallets(),
            &db.path(),
            false,
        )
        .unwrap();
        assert!(s.more);
        assert_eq!(s.wallets[0]["more"], true);
        assert_eq!(stored(&db).len(), 4, "nothing fetched, nothing deleted");
    }

    /// The `-32602` fallback is one page of the indexer's defaults (newest first, 100 rows):
    /// it is `more` and only adds, so older stored transfers outside that page stay.
    // regression: D150
    #[test]
    fn the_fallback_page_is_more_and_deletes_nothing() {
        let db = Db::new("fallback");
        let mut ix = fake(items());
        sync(
            &ix,
            &net("ephemery"),
            &data(),
            &wallets(),
            &db.path(),
            false,
        )
        .unwrap();
        ix.old = true;
        // The newest transfer only, as a default page would hold for a long history.
        ix.items.borrow_mut().retain(|i| i["block"] == 96);
        let s = sync(
            &ix,
            &net("ephemery"),
            &data(),
            &wallets(),
            &db.path(),
            false,
        )
        .unwrap();
        assert!(s.more);
        assert_eq!(s.wallets[0]["more"], true);
        assert_eq!(stored(&db).len(), 4);
    }

    /// A fallback page holds the newest transfers only: once the indexer takes options
    /// again, the next sync starts from where the last contiguous walk got (here, nowhere),
    /// not from the fallback's highest block, so the older transfers are fetched.
    // regression: D151
    #[test]
    fn a_fallback_page_leaves_the_resume_point_alone() {
        let db = Db::new("fallback-gap");
        let mut ix = fake(items());
        ix.old = true;
        ix.items.borrow_mut().retain(|i| i["block"] == 96);
        sync(
            &ix,
            &net("ephemery"),
            &data(),
            &wallets(),
            &db.path(),
            false,
        )
        .unwrap();
        assert_eq!(stored(&db).len(), 1);
        ix.old = false;
        *ix.items.borrow_mut() = items();
        sync(
            &ix,
            &net("ephemery"),
            &data(),
            &wallets(),
            &db.path(),
            false,
        )
        .unwrap();
        let last = ix.calls.borrow().last().unwrap().clone();
        assert_eq!(last[1]["from_block"], 0);
        assert_eq!(stored(&db).len(), 4);
    }

    /// `"kind": "token"` marks a token transfer in a mixed list, and an amount over u64 that
    /// came as a JSON number is kept, not stored as 0.
    // regression: D151
    #[test]
    fn a_token_kind_and_a_big_number_are_read() {
        let t = &transfers(&json!({"items": [
            {"kind": "token", "contract": "0x4444444444444444444444444444444444444444",
             "hash": h(1), "from": RAHUL, "to": SAVINGS, "value": "5", "block": 1},
            {"kind": "tx", "hash": h(2), "from": RAHUL, "to": SAVINGS,
             "value": 25_000_000_000_000_000_000f64, "block": 2},
        ]}))[..];
        assert_eq!(t[0].token, Some(Address::repeat_byte(0x44)));
        assert_eq!(t[1].token, None);
        assert_eq!(t[1].value, U256::from(25_000_000_000_000_000_000u128));
    }

    /// A token that calls itself ETH is never ETH, and an NFT moves no amount: skipped.
    // regression: D154
    #[test]
    fn a_token_named_eth_is_a_token_and_an_nft_is_skipped() {
        let tok = "0x4444444444444444444444444444444444444444";
        let t = &transfers(&json!({"token_transfers": [
            {"token": tok, "hash": h(1), "from": STRANGER, "to": SAVINGS, "value": "1000",
             "symbol": "eTh", "decimals": 0, "block": 1},
            {"token": tok, "hash": h(2), "from": STRANGER, "to": SAVINGS, "kind": 721,
             "nft_id": "7", "block": 2},
        ]}))[..];
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].symbol, None);
        assert_eq!(t[0].token, Some(Address::repeat_byte(0x44)));
    }

    #[test]
    fn an_indexer_without_options_is_asked_with_the_address_alone() {
        let db = Db::new("old");
        let mut ix = fake(items());
        ix.old = true;
        let v = answer(&ix, &net("ephemery"), &data(), &db.path(), &ask()).unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), 4);
        // One page of defaults can't be the whole history.
        assert_eq!(v["truncated"], true);
    }

    /// The real indexer lists an ETH transfer twice: the transaction, and its EIP-7708
    /// `Transfer` log as a token transfer from 0xff…fe. It is stored once, as ETH; a log with
    /// no transaction item (ETH sent inside a contract call) is ETH too.
    // regression: D148
    #[test]
    fn an_eip7708_log_is_the_same_eth_transfer() {
        let db = Db::new("7708");
        let log = "0xfffffffffffffffffffffffffffffffffffffffe";
        let ix = fake(vec![
            json!({"kind": "tx", "tx_hash": h(1), "from": SAVINGS, "to": RAHUL,
                   "value": "100000000000000", "block_number": 10, "timestamp": 1}),
            json!({"kind": "token", "tx_hash": h(1), "token": log, "from": SAVINGS, "to": RAHUL,
                   "value": "100000000000000", "block_number": 10, "timestamp": 1}),
            json!({"kind": "token", "tx_hash": h(2), "token": log, "from": STRANGER,
                   "to": SAVINGS, "value": "5", "block_number": 11, "timestamp": 2}),
        ]);
        let v = answer(&ix, &net("ephemery"), &data(), &db.path(), &ask()).unwrap();
        let rows = v["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{v:#}");
        assert!(
            rows.iter()
                .all(|r| r["asset"] == "ETH" && r["token"].is_null())
        );
        assert_eq!(
            rows[1]["summary"],
            "Sent 0.0001 ETH to rahul from savings. Not in the engine's history."
        );
    }

    #[test]
    fn junk_items_are_skipped() {
        let db = Db::new("junk");
        let ix = fake(vec![
            item(9, STRANGER, SAVINGS, "7", 5),
            json!({"hash": "not a hash", "from": STRANGER, "to": SAVINGS}),
            json!({"note": "no hash here"}),
            json!("a string"),
        ]);
        let v = answer(&ix, &net("ephemery"), &data(), &db.path(), &ask()).unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), 1);
        assert_eq!(v["rows"][0]["amount_atomic"], "7");
    }

    #[test]
    fn open_requests_are_matched_and_history_marks_in_history() {
        let db = Db::new("requests");
        let mut w = storage::Writer::open(&db.path()).unwrap();
        let run = storage::run_id();
        w.add_request(&storage::NewRequest {
            run_id: &run,
            requested_at: 1,
            intent: "request",
            sha256: "x",
            approver: None,
        })
        .unwrap();
        // Rahul was asked for 0.1 ETH into savings: h(1) pays it.
        w.add_payment_request(&storage::NewPaymentRequest {
            run_id: &run,
            chain_id: ID,
            wallet_name: "savings",
            to_address: SAVINGS.parse().unwrap(),
            counterparty_name: Some("rahul"),
            counterparty_address: RAHUL.parse().unwrap(),
            amount_wei: U256::from(100_000_000_000_000_000u64),
            uri: "ethereum:x",
            asset: None,
        })
        .unwrap();
        drop(w);
        let ix = fake(items());
        let v = answer(&ix, &net("ephemery"), &data(), &db.path(), &ask()).unwrap();
        let first = (v["rows"].as_array().unwrap().iter())
            .find(|r| r["tx_hash"] == h(1))
            .unwrap()
            .clone();
        assert_eq!(first["matches_request"], 1);
        assert!(
            first["summary"]
                .as_str()
                .unwrap()
                .ends_with("It fits open payment request #1.")
        );
        assert_eq!(v["requests_matched"], json!([{"id": 1, "tx_hash": h(1)}]));
    }

    // regression: D188
    #[test]
    fn a_token_request_is_never_matched_to_an_eth_transfer() {
        let db = Db::new("token-requests");
        let mut w = storage::Writer::open(&db.path()).unwrap();
        let run = storage::run_id();
        w.add_request(&storage::NewRequest {
            run_id: &run,
            requested_at: 1,
            intent: "request",
            sha256: "x",
            approver: None,
        })
        .unwrap();
        // The same number as h(1)'s ETH amount, but in USDT's atomic units (D188).
        w.add_payment_request(&storage::NewPaymentRequest {
            run_id: &run,
            chain_id: ID,
            wallet_name: "savings",
            to_address: SAVINGS.parse().unwrap(),
            counterparty_name: Some("rahul"),
            counterparty_address: RAHUL.parse().unwrap(),
            amount_wei: U256::from(100_000_000_000_000_000u64),
            uri: "ethereum:x",
            asset: Some("USDT"),
        })
        .unwrap();
        drop(w);
        let ix = fake(items());
        let v = answer(&ix, &net("ephemery"), &data(), &db.path(), &ask()).unwrap();
        assert_eq!(v["requests_matched"], json!([]));
    }

    #[test]
    fn since_reads_spans_and_dates() {
        assert_eq!(since_secs("7d", 1_000_000).unwrap(), 1_000_000 - 7 * 86_400);
        assert_eq!(since_secs("1970-01-02", 0).unwrap(), 86_400);
        assert_eq!(since_secs("2026-11-01", 0).unwrap(), 1_793_491_200);
        assert!(since_secs("last week", 0).is_err());
        assert!(since_secs("2026-13-01", 0).is_err());
        // A day the month doesn't have is refused, not read as early March (SQLite would).
        assert!(since_secs("2026-02-31", 0).is_err());
        assert_eq!(since_secs("2028-02-29", 0).unwrap(), 1_835_395_200);
        // The same reading as `query log --since`: a month or a year is its start.
        assert_eq!(since_secs("2026-11", 0).unwrap(), 1_793_491_200);
    }
}
