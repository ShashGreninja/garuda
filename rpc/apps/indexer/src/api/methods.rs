//! The 30 `idx_*` methods. Reference: INDEXER-V2-API.md.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use alloy_primitives::U256;
use postgres::types::{FromSql, ToSql};
use postgres::Row;
use serde_json::{json, Value};

use super::params::{bad, cursor_str, page, range, ApiErr, Page, Range, P};
use crate::ingest::write::{
    ROLE_CREATED, ROLE_RECIPIENT, ROLE_SENDER, ROLE_TOKEN_CONTRACT, ROLE_TOKEN_RECIPIENT, ROLE_TOKEN_SENDER,
};
use crate::db::{Arg, Conn};
use crate::state::{Heads, Shared};
use crate::util::{addr_str, day_of, day_str, hex_str, now, Addr, ZERO_ADDR};

type R = Result<Value, ApiErr>;

pub const METHODS: &[&str] = &[
    "idx_addressActivity",
    "idx_addressSummary",
    "idx_addressDaily",
    "idx_counterparties",
    "idx_txCount",
    "idx_pairSummary",
    "idx_pairTxs",
    "idx_hasSentTo",
    "idx_spent",
    "idx_received",
    "idx_spendByCounterparty",
    "idx_wouldExceed",
    "idx_tx",
    "idx_txByNonce",
    "idx_contractCalls",
    "idx_tokenTransfers",
    "idx_tokenActivity",
    "idx_tokenInfo",
    "idx_tokenBalance",
    "idx_topTokens",
    "idx_feesPaid",
    "idx_gasPriceStats",
    "idx_mostExpensiveTx",
    "idx_blockAtTime",
    "idx_block",
    "idx_networkDaily",
    "idx_topAddresses",
    "idx_newContracts",
    "idx_syncStatus",
    "idx_stats",
];

/// Reads only the GraphQL service uses (not offered over JSON-RPC).
pub const GRAPHQL_ONLY: &[&str] = &["gql_blockTransactions"];

pub async fn call(sh: &Arc<Shared>, method: &str, params: Value) -> R {
    if !METHODS.contains(&method) {
        return Err(ApiErr::Unknown(method.to_string()));
    }
    let db = sh.db().ok_or(ApiErr::NotReady)?;
    let sh = sh.clone();
    let method = method.to_string();
    tokio::task::spawn_blocking(move || {
        let chain_id = db.chain_id;
        db.read(|c| run(c, &sh, chain_id, &method, params))?
    })
    .await
    .map_err(|e| ApiErr::Internal(e.to_string()))?
}

/// Run one method on `c`, inside whatever transaction the caller has open (one per JSON-RPC call;
/// one per request for GraphQL). Blocking.
pub fn run(c: &mut Conn, sh: &Shared, chain_id: u64, method: &str, params: Value) -> R {
    if !METHODS.contains(&method) && !GRAPHQL_ONLY.contains(&method) {
        return Err(ApiErr::Unknown(method.to_string()));
    }
    let p = P::new(params)?;
    let mut x = X { c, heads: sh.heads(), sh, chain_id };
    x.dispatch(method, &p)
}

struct X<'a> {
    c: &'a mut Conn,
    heads: Heads,
    sh: &'a Shared,
    chain_id: u64,
}


fn g<'a, T: FromSql<'a>>(r: &'a Row, i: usize) -> Result<T, ApiErr> {
    Ok(r.try_get(i)?)
}

/// A `NUMERIC::text` column → U256.
fn n(r: &Row, i: usize) -> Result<U256, ApiErr> {
    let s: String = g(r, i)?;
    crate::db::num(&s).map_err(|e| ApiErr::Internal(format!("db: {e}")))
}

fn n_opt(r: &Row, i: usize) -> Result<Option<U256>, ApiErr> {
    match g::<Option<String>>(r, i)? {
        Some(s) => crate::db::num(&s).map(Some).map_err(|e| ApiErr::Internal(format!("db: {e}"))),
        None => Ok(None),
    }
}

fn dec(r: &Row, i: usize) -> Result<String, ApiErr> {
    Ok(n(r, i)?.to_string())
}

const TX_SQL: &str = "SELECT t.block, t.tx_index, t.hash, fa.addr, ta.addr, ca.addr, t.nonce, t.value::text, t.tx_type,
       t.gas_used, t.gas_price, t.priority_fee, t.fee::text, t.status, t.selector, b.ts
FROM transactions t
JOIN addresses fa ON fa.id = t.from_id
LEFT JOIN addresses ta ON ta.id = t.to_id
LEFT JOIN addresses ca ON ca.id = t.created_id
JOIN blocks b ON b.number = t.block";

fn tx_row(r: &Row) -> Result<Value, ApiErr> {
    let hash: Vec<u8> = g(r, 2)?;
    let from: Vec<u8> = g(r, 3)?;
    let to: Option<Vec<u8>> = g(r, 4)?;
    let created: Option<Vec<u8>> = g(r, 5)?;
    let selector: Option<Vec<u8>> = g(r, 14)?;
    Ok(json!({
        "hash": hex_str(&hash),
        "block": g::<i64>(r, 0)?,
        "tx_index": g::<i64>(r, 1)?,
        "timestamp": g::<i64>(r, 15)?,
        "from": addr_str(&from),
        "to": to.as_deref().map(addr_str),
        "created_contract": created.as_deref().map(addr_str),
        "nonce": g::<i64>(r, 6)?,
        "value_wei": dec(r, 7)?,
        "type": g::<i64>(r, 8)?,
        "gas_used": g::<i64>(r, 9)?,
        "gas_price_wei": g::<i64>(r, 10)?.to_string(),
        "priority_fee_wei": g::<Option<i64>>(r, 11)?.map(|v| v.to_string()),
        "fee_wei": dec(r, 12)?,
        "status": if g::<i64>(r, 13)? == 1 { "success" } else { "failed" },
        "selector": selector.as_deref().map(hex_str),
    }))
}

const TT_SQL: &str = "SELECT tt.block, tt.tx_index, tt.log_index, t.hash, b.ts, ka.addr, fa.addr, ta.addr, tt.amount::text, tt.nft_id::text
FROM token_transfers tt
JOIN transactions t ON t.block = tt.block AND t.tx_index = tt.tx_index
JOIN blocks b ON b.number = tt.block
JOIN addresses ka ON ka.id = tt.token_id
JOIN addresses fa ON fa.id = tt.from_id
JOIN addresses ta ON ta.id = tt.to_id";

fn tt_row(r: &Row) -> Result<Value, ApiErr> {
    let hash: Vec<u8> = g(r, 3)?;
    let token: Vec<u8> = g(r, 5)?;
    let from: Vec<u8> = g(r, 6)?;
    let to: Vec<u8> = g(r, 7)?;
    let amount = n_opt(r, 8)?;
    let nft = n_opt(r, 9)?;
    Ok(json!({
        "block": g::<i64>(r, 0)?,
        "tx_index": g::<i64>(r, 1)?,
        "log_index": g::<i64>(r, 2)?,
        "tx_hash": hex_str(&hash),
        "timestamp": g::<i64>(r, 4)?,
        "token": addr_str(&token),
        "kind": if nft.is_some() { 721 } else { 20 },
        "from": addr_str(&from),
        "to": addr_str(&to),
        "amount": amount.map(|a| a.to_string()),
        "nft_id": nft.map(|a| a.to_string()),
        "mint": from == ZERO_ADDR,
        "burn": to == ZERO_ADDR,
    }))
}

const WD_SQL: &str = "SELECT w.block, w.idx, b.ts, w.validator, a.addr, w.amount_gwei
FROM withdrawals w JOIN blocks b ON b.number = w.block JOIN addresses a ON a.id = w.address_id";

fn wd_row(r: &Row) -> Result<Value, ApiErr> {
    let addr: Vec<u8> = g(r, 4)?;
    Ok(json!({
        "block": g::<i64>(r, 0)?,
        "index": g::<i64>(r, 1)?,
        "timestamp": g::<i64>(r, 2)?,
        "validator": g::<i64>(r, 3)?,
        "address": addr_str(&addr),
        "amount_wei": gwei(g(r, 5)?),
    }))
}

fn gwei(g: i64) -> String {
    (U256::from(g.max(0) as u64) * U256::from(1_000_000_000u64)).to_string()
}

fn refs(args: &[Arg]) -> Vec<&(dyn ToSql + Sync)> {
    args.iter().map(|a| a.as_ref() as &(dyn ToSql + Sync)).collect()
}

fn i(v: i64) -> Arg {
    Box::new(v)
}

fn blob(b: &[u8]) -> Arg {
    Box::new(b.to_vec())
}

/// Wrap a page of items: drop the lookahead row, emit next_cursor.
fn paged(mut items: Vec<Value>, keys: Vec<(i64, i64)>, pg: &Page) -> Value {
    let more = items.len() as i64 > pg.limit;
    items.truncate(pg.limit as usize);
    let next = if more { keys.get(pg.limit as usize - 1).map(|&(a, b)| cursor_str(a, b)) } else { None };
    json!({"items": items, "next_cursor": next})
}

fn status_filter(p: &P, default: &'static str, col: &str) -> Result<String, ApiErr> {
    Ok(match p.o_enum("status", &["success", "failed", "any"], default)?.as_str() {
        "success" => format!(" AND {col} = 1"),
        "failed" => format!(" AND {col} = 0"),
        _ => String::new(),
    })
}

impl X<'_> {
    fn dispatch(&mut self, method: &str, p: &P) -> R {
        match method {
            "idx_addressActivity" => self.address_activity(p),
            "idx_addressSummary" => self.address_summary(p),
            "idx_addressDaily" => self.address_daily(p),
            "idx_counterparties" => self.counterparties(p),
            "idx_txCount" => self.tx_count(p),
            "idx_pairSummary" => self.pair_summary(p),
            "idx_pairTxs" => self.pair_txs(p),
            "idx_hasSentTo" => self.has_sent_to(p),
            "idx_spent" => self.spent(p),
            "idx_received" => self.received(p),
            "idx_spendByCounterparty" => self.spend_by_counterparty(p),
            "idx_wouldExceed" => self.would_exceed(p),
            "idx_tx" => self.tx(p),
            "idx_txByNonce" => self.tx_by_nonce(p),
            "idx_contractCalls" => self.contract_calls(p),
            "idx_tokenTransfers" => self.token_transfers(p),
            "idx_tokenActivity" => self.token_activity(p),
            "idx_tokenInfo" => self.token_info(p),
            "idx_tokenBalance" => self.token_balance(p),
            "idx_topTokens" => self.top_tokens(p),
            "idx_feesPaid" => self.fees_paid(p),
            "idx_gasPriceStats" => self.gas_price_stats(p),
            "idx_mostExpensiveTx" => self.most_expensive_tx(p),
            "idx_blockAtTime" => self.block_at_time(p),
            "idx_block" => self.block(p),
            "idx_networkDaily" => self.network_daily(p),
            "idx_topAddresses" => self.top_addresses(p),
            "idx_newContracts" => self.new_contracts(p),
            "idx_syncStatus" => self.sync_status(),
            "idx_stats" => self.stats(),
            "gql_blockTransactions" => self.block_transactions(p),
            other => Err(ApiErr::Unknown(other.to_string())),
        }
    }

    // ---------- shared lookups ----------

    /// Rows of a query whose SQL and parameters were built at runtime.
    fn q(&mut self, sql: &str, args: &[Arg]) -> Result<Vec<Row>, ApiErr> {
        Ok(self.c.query(sql, &refs(args))?)
    }

    fn rows(&mut self, sql: &str, args: &[Arg], f: fn(&Row) -> Result<Value, ApiErr>) -> Result<Vec<Value>, ApiErr> {
        self.q(sql, args)?.iter().map(f).collect()
    }

    fn aid(&mut self, a: &Addr) -> Result<Option<i64>, ApiErr> {
        let a: &[u8] = &a[..];
        Ok(self.c.query_opt("SELECT id FROM addresses WHERE addr = $1", &[&a])?.map(|r| r.get(0)))
    }

    fn seen(&mut self, block: Option<i64>) -> Result<Value, ApiErr> {
        let Some(b) = block else { return Ok(Value::Null) };
        let ts: Option<i64> = self.c.query_opt("SELECT ts FROM blocks WHERE number = $1", &[&b])?.map(|r| r.get(0));
        Ok(json!({"block": b, "timestamp": ts}))
    }

    /// Checksummed addresses of many ids in one query.
    fn addrs_of(&mut self, ids: &[i64]) -> Result<HashMap<i64, String>, ApiErr> {
        let mut out = HashMap::new();
        for r in &self.c.query("SELECT id, addr FROM addresses WHERE id = ANY($1)", &[&ids])? {
            out.insert(g::<i64>(r, 0)?, addr_str(&g::<Vec<u8>>(r, 1)?));
        }
        Ok(out)
    }

    /// `{"block", "timestamp"}` for many blocks in one query.
    fn seen_many(&mut self, blocks: &[i64]) -> Result<HashMap<i64, Value>, ApiErr> {
        let mut ts = HashMap::new();
        for r in &self.c.query("SELECT number, ts FROM blocks WHERE number = ANY($1)", &[&blocks])? {
            ts.insert(g::<i64>(r, 0)?, g::<i64>(r, 1)?);
        }
        let mut out = HashMap::new();
        for &b in blocks {
            let t = ts.get(&b).copied();
            out.insert(b, json!({"block": b, "timestamp": t}));
        }
        Ok(out)
    }

    fn tx_at(&mut self, block: i64, idx: i64) -> Result<Option<Value>, ApiErr> {
        let sql = format!("{TX_SQL} WHERE t.block = $1 AND t.tx_index = $2");
        self.c.query_opt(&sql, &[&block, &idx])?.as_ref().map(tx_row).transpose()
    }

    fn range(&mut self, p: &P) -> Result<Range, ApiErr> {
        range(self.c, p, self.heads, None)
    }

    // ---------- 1. address ----------

    fn address_activity(&mut self, p: &P) -> R {
        let addr = p.addr(0, "address")?;
        let rg = self.range(p)?;
        let pg = page(p)?;
        let empty = json!({"items": [], "next_cursor": null});
        let Some(a) = self.aid(&addr)? else { return Ok(empty) };
        if rg.is_empty() {
            return Ok(empty);
        }
        let dir = p.o_enum("direction", &["in", "out", "any"], "any")?;
        let kinds: Vec<String> = match p.o_list("kinds")? {
            Some(l) => l.iter().map(|v| v.as_str().unwrap_or_default().to_string()).collect(),
            None => vec!["tx".into(), "token".into(), "withdrawal".into(), "created".into()],
        };
        for k in &kinds {
            if !["tx", "token", "withdrawal", "created"].contains(&k.as_str()) {
                return Err(bad(format!("unknown kind {k:?}")));
            }
        }
        let has = |k: &str| kinds.iter().any(|x| x == k);
        let (out_m, in_m) = (dir != "in", dir != "out");
        let mut mask = 0;
        if has("tx") {
            mask |= if out_m { ROLE_SENDER } else { 0 } | if in_m { ROLE_RECIPIENT } else { 0 };
        }
        if has("token") {
            mask |= if out_m { ROLE_TOKEN_SENDER } else { 0 } | if in_m { ROLE_TOKEN_RECIPIENT } else { 0 };
            if dir == "any" {
                mask |= ROLE_TOKEN_CONTRACT;
            }
        }
        if has("created") && in_m {
            mask |= ROLE_CREATED;
        }
        let counterparty = p.o_addr("counterparty")?;
        let min_value = p.o_u256("min_value_wei")?;
        let token = p.o_addr("token")?;
        let token_id = match token {
            Some(t) => match self.aid(&t)? {
                Some(id) => Some(id),
                None => return Ok(empty),
            },
            None => None,
        };

        // (block, pos, item)
        let mut merged: Vec<(i64, i64, Value)> = Vec::new();
        if mask != 0 {
            let (cur, ord) = pg.keyset("a.block", "a.tx_index");
            let mut sql = format!(
                "SELECT a.block, a.tx_index, a.roles FROM appearances a
                 JOIN transactions t ON t.block = a.block AND t.tx_index = a.tx_index
                 WHERE a.address_id = $1 AND a.block BETWEEN $2 AND $3 AND (a.roles & $4) <> 0{cur}{}",
                status_filter(p, "any", "t.status")?
            );
            let mut args = vec![i(a), i(rg.lo), i(rg.hi), i(mask)];
            if let Some(cp) = counterparty {
                let Some(cpid) = self.aid(&cp)? else { return Ok(empty) };
                sql += &format!(" AND (t.from_id = ${0} OR t.to_id = ${0})", args.len() + 1);
                args.push(i(cpid));
            }
            if let Some(mv) = min_value {
                sql += &format!(" AND t.value >= ${}::text::numeric", args.len() + 1);
                args.push(Box::new(mv.to_string()));
            }
            if let Some(tid) = token_id {
                sql += &format!(
                    " AND EXISTS (SELECT 1 FROM token_transfers x WHERE x.block = a.block AND x.tx_index = a.tx_index AND x.token_id = ${})",
                    args.len() + 1
                );
                args.push(i(tid));
            }
            sql += &format!(" ORDER BY a.block {ord}, a.tx_index {ord} LIMIT {}", pg.limit + 1);
            let hits: Vec<(i64, i64, i64)> =
                self.q(&sql, &args)?.iter().map(|r| Ok((g(r, 0)?, g(r, 1)?, g(r, 2)?))).collect::<Result<_, ApiErr>>()?;
            // Two queries for the whole page instead of two per hit.
            let (bs, ixs): (Vec<i64>, Vec<i64>) = hits.iter().map(|h| (h.0, h.1)).unzip();
            let mut txs: HashMap<(i64, i64), Value> = HashMap::new();
            let sql = format!("{TX_SQL} JOIN UNNEST($1::bigint[], $2::bigint[]) AS k(b, i) ON t.block = k.b AND t.tx_index = k.i");
            for r in &self.c.query(&sql, &[&bs, &ixs])? {
                let v = tx_row(r)?;
                txs.insert(tx_key(&v), v);
            }
            let mut tts_sql = format!(
                "{TT_SQL} JOIN UNNEST($1::bigint[], $2::bigint[]) AS k(b, i) ON tt.block = k.b AND tt.tx_index = k.i
                 WHERE (tt.from_id = $3 OR tt.to_id = $3 OR tt.token_id = $3)"
            );
            let mut targs: Vec<Arg> = vec![Box::new(bs), Box::new(ixs), i(a)];
            if let Some(tid) = token_id {
                tts_sql += " AND tt.token_id = $4";
                targs.push(i(tid));
            }
            tts_sql += " ORDER BY tt.block, tt.tx_index, tt.log_index";
            let mut tts: HashMap<(i64, i64), Vec<Value>> = HashMap::new();
            for v in self.rows(&tts_sql, &targs, tt_row)? {
                tts.entry(tx_key(&v)).or_default().push(v);
            }
            for (b, ix, roles) in hits {
                let Some(tx) = txs.remove(&(b, ix)) else { continue };
                merged.push((b, ix, activity_item(roles, tx, tts.remove(&(b, ix)).unwrap_or_default())));
            }
        }
        if has("withdrawal") && in_m && counterparty.is_none() && token.is_none() {
            const WD_POS: i64 = 1_000_000;
            let (cur, ord) = pg.keyset("w.block", &format!("({WD_POS} + w.idx)"));
            let mut sql = format!("{WD_SQL} WHERE w.address_id = $1 AND w.block BETWEEN $2 AND $3{cur}");
            let mut args = vec![i(a), i(rg.lo), i(rg.hi)];
            if let Some(mv) = min_value {
                sql += " AND w.amount_gwei::numeric * 1000000000 >= $4::text::numeric";
                args.push(Box::new(mv.to_string()));
            }
            sql += &format!(" ORDER BY w.block {ord}, w.idx {ord} LIMIT {}", pg.limit + 1);
            for w in self.rows(&sql, &args, wd_row)? {
                let (b, ix) = (w["block"].as_i64().unwrap_or(0), w["index"].as_i64().unwrap_or(0));
                merged.push((b, WD_POS + ix, json!({"kind": "withdrawal", "direction": "in", "withdrawal": w})));
            }
        }
        merged.sort_by(|x, y| if pg.desc { (y.0, y.1).cmp(&(x.0, x.1)) } else { (x.0, x.1).cmp(&(y.0, y.1)) });
        let keys = merged.iter().map(|m| (m.0, m.1)).collect();
        Ok(paged(merged.into_iter().map(|m| m.2).collect(), keys, &pg))
    }

    fn address_summary(&mut self, p: &P) -> R {
        let addr = p.addr(0, "address")?;
        let Some(a) = self.aid(&addr)? else { return Ok(Value::Null) };
        let r = self.c.query_one("SELECT first_block, is_contract FROM addresses WHERE id = $1", &[&a])?;
        let (first_block, is_contract): (i64, bool) = (g(&r, 0)?, g(&r, 1)?);
        let r = self.c.query_one(
            "SELECT COALESCE(SUM(tx_out),0)::bigint, COALESCE(SUM(tx_in),0)::bigint, COALESCE(SUM(tx_failed),0)::bigint,
                    COALESCE(SUM(wei_out),0)::text, COALESCE(SUM(wei_in),0)::text, COALESCE(SUM(fee_wei),0)::text,
                    COALESCE(SUM(wd_count),0)::bigint, COALESCE(SUM(withdrawn_gwei),0)::bigint,
                    COALESCE(SUM(tt_out),0)::bigint, COALESCE(SUM(tt_in),0)::bigint
             FROM address_daily WHERE address_id = $1",
            &[&a],
        )?;
        let mut out = json!({
            "tx_out": g::<i64>(&r, 0)?, "tx_in": g::<i64>(&r, 1)?, "tx_failed": g::<i64>(&r, 2)?,
            "wei_out": dec(&r, 3)?, "wei_in": dec(&r, 4)?, "fees_paid_wei": dec(&r, 5)?,
            "withdrawal_count": g::<i64>(&r, 6)?, "withdrawals_wei": gwei(g(&r, 7)?),
            "token_transfers_out": g::<i64>(&r, 8)?, "token_transfers_in": g::<i64>(&r, 9)?,
        });
        let r = self.c.query_one(
            "SELECT (SELECT MAX(block) FROM appearances WHERE address_id = $1),
                    (SELECT MAX(block) FROM withdrawals WHERE address_id = $1),
                    (SELECT MAX(nonce) FROM transactions WHERE from_id = $1),
                    (SELECT COUNT(*) FROM pairs WHERE from_id = $1),
                    (SELECT COUNT(*) FROM pairs WHERE to_id = $1)",
            &[&a],
        )?;
        let (last_app, last_wd, max_nonce): (Option<i64>, Option<i64>, Option<i64>) = (g(&r, 0)?, g(&r, 1)?, g(&r, 2)?);
        let (cp_out, cp_in): (i64, i64) = (g(&r, 3)?, g(&r, 4)?);
        out["address"] = json!(addr_str(&addr));
        out["is_contract"] = json!(is_contract);
        out["first_seen"] = self.seen(Some(first_block))?;
        out["last_seen"] = self.seen(last_app.max(last_wd).or(Some(first_block)))?;
        out["next_nonce"] = json!(max_nonce.map(|n| n + 1).unwrap_or(0));
        out["counterparties_out"] = json!(cp_out);
        out["counterparties_in"] = json!(cp_in);
        Ok(out)
    }

    fn day_window(&self, p: &P, default_days: i64) -> Result<(i64, i64), ApiErr> {
        let to_day = day_of(p.o_int("to_time")?.unwrap_or_else(now));
        let from_day = match p.o_int("from_time")? {
            Some(t) => day_of(t),
            None => to_day - p.o_int("days")?.unwrap_or(default_days).clamp(1, 366) + 1,
        };
        if to_day - from_day > 366 {
            return Err(bad("at most 366 days"));
        }
        Ok((from_day, to_day))
    }

    fn address_daily(&mut self, p: &P) -> R {
        let addr = p.addr(0, "address")?;
        let (d0, d1) = self.day_window(p, 30)?;
        let fill = p.o_bool("fill_empty")?.unwrap_or(true);
        let mut by_day: BTreeMap<i64, Value> = BTreeMap::new();
        if let Some(a) = self.aid(&addr)? {
            let rows = self.c.query(
                "SELECT day, tx_out, tx_in, tx_failed, wei_out::text, wei_in::text, fee_wei::text, withdrawn_gwei, tt_out, tt_in
                 FROM address_daily WHERE address_id = $1 AND day BETWEEN $2 AND $3 ORDER BY day",
                &[&a, &d0, &d1],
            )?;
            for r in &rows {
                let day: i64 = g(r, 0)?;
                by_day.insert(
                    day,
                    json!({
                        "day": day_str(day), "tx_out": g::<i64>(r, 1)?, "tx_in": g::<i64>(r, 2)?,
                        "tx_failed": g::<i64>(r, 3)?, "wei_out": dec(r, 4)?,
                        "wei_in": dec(r, 5)?, "fees_wei": dec(r, 6)?,
                        "withdrawals_wei": gwei(g(r, 7)?), "token_transfers_out": g::<i64>(r, 8)?,
                        "token_transfers_in": g::<i64>(r, 9)?,
                    }),
                );
            }
        }
        if fill {
            for d in d0..=d1 {
                by_day.entry(d).or_insert_with(|| {
                    json!({"day": day_str(d), "tx_out": 0, "tx_in": 0, "tx_failed": 0, "wei_out": "0", "wei_in": "0",
                           "fees_wei": "0", "withdrawals_wei": "0", "token_transfers_out": 0, "token_transfers_in": 0})
                });
            }
        }
        Ok(Value::Array(by_day.into_values().collect()))
    }

    fn counterparties(&mut self, p: &P) -> R {
        let addr = p.addr(0, "address")?;
        let pg = page(p)?;
        let dir = p.o_enum("direction", &["out", "in"], "out")?;
        let sort = p.o_enum("sort", &["recent", "volume", "count"], "recent")?;
        let Some(a) = self.aid(&addr)? else { return Ok(json!({"items": [], "next_cursor": null})) };
        let (me, other) = if dir == "out" { ("from_id", "to_id") } else { ("to_id", "from_id") };
        let sql = format!(
            "SELECT o.addr, p.tx_count, p.wei_total::text, p.first_block, p.last_block
             FROM pairs p JOIN addresses o ON o.id = p.{other} WHERE p.{me} = $1"
        );
        let mut list: Vec<(Vec<u8>, i64, U256, i64, i64)> = self
            .c
            .query(&sql, &[&a])?
            .iter()
            .map(|r| Ok((g(r, 0)?, g(r, 1)?, n(r, 2)?, g(r, 3)?, g(r, 4)?)))
            .collect::<Result<_, ApiErr>>()?;
        match sort.as_str() {
            "volume" => list.sort_by(|x, y| y.2.cmp(&x.2).then(y.4.cmp(&x.4))),
            "count" => list.sort_by(|x, y| y.1.cmp(&x.1).then(y.4.cmp(&x.4))),
            _ => list.sort_by(|x, y| y.4.cmp(&x.4).then(x.0.cmp(&y.0))),
        }
        let off = pg.offset().max(0) as usize;
        let total = list.len();
        let page: Vec<_> = list.into_iter().skip(off).take(pg.limit as usize).collect();
        let blocks: Vec<i64> = page.iter().flat_map(|x| [x.3, x.4]).collect();
        let seen = self.seen_many(&blocks)?;
        let mut items = Vec::new();
        for (addr, count, total_wei, first, last) in page {
            items.push(json!({
                "address": addr_str(&addr), "tx_count": count, "total_wei": total_wei.to_string(),
                "first_seen": seen[&first], "last_seen": seen[&last],
            }));
        }
        let end = off + items.len();
        Ok(json!({"items": items, "next_cursor": (end < total).then(|| cursor_str(0, end as i64))}))
    }

    fn tx_count(&mut self, p: &P) -> R {
        let addr = p.addr(0, "address")?;
        let rg = self.range(p)?;
        let Some(a) = self.aid(&addr)? else { return Ok(json!({"total": 0, "out": 0, "in": 0})) };
        let r = self.c.query_one(
            "SELECT COUNT(*), COUNT(*) FILTER (WHERE (roles & 1) <> 0), COUNT(*) FILTER (WHERE (roles & 2) <> 0)
             FROM appearances WHERE address_id = $1 AND block BETWEEN $2 AND $3 AND (roles & 3) <> 0",
            &[&a, &rg.lo, &rg.hi],
        )?;
        Ok(json!({"total": g::<i64>(&r, 0)?, "out": g::<i64>(&r, 1)?, "in": g::<i64>(&r, 2)?}))
    }

    // ---------- 2. pair ----------

    fn pair_row(&mut self, from: i64, to: i64) -> R {
        let row = self.c.query_opt(
            "SELECT tx_count, wei_total::text, first_block, last_block FROM pairs WHERE from_id = $1 AND to_id = $2",
            &[&from, &to],
        )?;
        Ok(match row {
            None => Value::Null,
            Some(r) => {
                let (cnt, w, f, l): (i64, String, i64, i64) = (g(&r, 0)?, dec(&r, 1)?, g(&r, 2)?, g(&r, 3)?);
                json!({"tx_count": cnt, "total_wei": w, "first_seen": self.seen(Some(f))?, "last_seen": self.seen(Some(l))?})
            }
        })
    }

    fn pair_summary(&mut self, p: &P) -> R {
        let (a, b) = (p.addr(0, "a")?, p.addr(1, "b")?);
        let (Some(ai), Some(bi)) = (self.aid(&a)?, self.aid(&b)?) else {
            return Ok(json!({"a_to_b": null, "b_to_a": null}));
        };
        Ok(json!({"a_to_b": self.pair_row(ai, bi)?, "b_to_a": self.pair_row(bi, ai)?}))
    }

    fn pair_txs(&mut self, p: &P) -> R {
        let (from, to) = (p.addr(0, "from")?, p.addr(1, "to")?);
        let rg = self.range(p)?;
        let pg = page(p)?;
        let (Some(f), Some(t)) = (self.aid(&from)?, self.aid(&to)?) else {
            return Ok(json!({"items": [], "next_cursor": null}));
        };
        let (cur, ord) = pg.keyset("t.block", "t.tx_index");
        let sql = format!(
            "{TX_SQL} WHERE t.from_id = $1 AND t.to_id = $2 AND t.block BETWEEN $3 AND $4{cur}{}
             ORDER BY t.block {ord}, t.tx_index {ord} LIMIT {}",
            status_filter(p, "any", "t.status")?,
            pg.limit + 1
        );
        let items = self.rows(&sql, &[i(f), i(t), i(rg.lo), i(rg.hi)], tx_row)?;
        let keys = items.iter().map(tx_key).collect();
        Ok(paged(items, keys, &pg))
    }

    fn has_sent_to(&mut self, p: &P) -> R {
        let (from, to) = (p.addr(0, "from")?, p.addr(1, "to")?);
        let (Some(f), Some(t)) = (self.aid(&from)?, self.aid(&to)?) else { return Ok(json!(false)) };
        let r = self.c.query_one("SELECT EXISTS(SELECT 1 FROM pairs WHERE from_id = $1 AND to_id = $2)", &[&f, &t])?;
        Ok(json!(g::<bool>(&r, 0)?))
    }

    // ---------- 3. spending ----------

    /// (total value of successful sends, count, fees of all sends) from `a` [to `to`] in range.
    fn sent_totals(&mut self, a: i64, to: Option<i64>, rg: Range) -> Result<(U256, i64, U256), ApiErr> {
        let r = match to {
            Some(t) => self.c.query_one(
                "SELECT COALESCE(SUM(CASE WHEN status = 1 THEN value END), 0)::text, COUNT(*) FILTER (WHERE status = 1),
                        COALESCE(SUM(fee), 0)::text
                 FROM transactions WHERE from_id = $1 AND to_id = $2 AND block BETWEEN $3 AND $4",
                &[&a, &t, &rg.lo, &rg.hi],
            )?,
            None => self.c.query_one(
                "SELECT COALESCE(SUM(CASE WHEN t.status = 1 THEN t.value END), 0)::text, COUNT(*) FILTER (WHERE t.status = 1),
                        COALESCE(SUM(t.fee), 0)::text
                 FROM appearances a JOIN transactions t ON t.block = a.block AND t.tx_index = a.tx_index
                 WHERE a.address_id = $1 AND a.block BETWEEN $2 AND $3 AND (a.roles & 1) <> 0",
                &[&a, &rg.lo, &rg.hi],
            )?,
        };
        Ok((n(&r, 0)?, g(&r, 1)?, n(&r, 2)?))
    }

    fn spent(&mut self, p: &P) -> R {
        let payer = p.addr(0, "payer")?;
        let to = p.o_addr("to")?;
        let fees = p.o_bool("include_fees")?.unwrap_or(false);
        let rg = self.range(p)?;
        let zero = json!({"total_wei": "0", "tx_count": 0, "fees_wei": if fees { json!("0") } else { Value::Null }, "from_block": rg.lo, "to_block": rg.hi});
        let Some(a) = self.aid(&payer)? else { return Ok(zero) };
        let to_id = match to {
            Some(t) => match self.aid(&t)? {
                Some(id) => Some(id),
                None => return Ok(zero),
            },
            None => None,
        };
        if rg.is_empty() {
            return Ok(zero);
        }
        let (total, n, fee) = self.sent_totals(a, to_id, rg)?;
        Ok(json!({"total_wei": total.to_string(), "tx_count": n,
                  "fees_wei": if fees { json!(fee.to_string()) } else { Value::Null },
                  "from_block": rg.lo, "to_block": rg.hi}))
    }

    fn received(&mut self, p: &P) -> R {
        let addr = p.addr(0, "address")?;
        let from = p.o_addr("from")?;
        let wds = p.o_bool("include_withdrawals")?.unwrap_or(false);
        let rg = self.range(p)?;
        let zero = json!({"total_wei": "0", "tx_count": 0, "withdrawals_wei": if wds { json!("0") } else { Value::Null }});
        let Some(a) = self.aid(&addr)? else { return Ok(zero) };
        if rg.is_empty() {
            return Ok(zero);
        }
        let (total, cnt) = match from {
            Some(f) => {
                let Some(fid) = self.aid(&f)? else { return Ok(zero) };
                let (t, cnt, _) = self.sent_totals(fid, Some(a), rg)?;
                (t, cnt)
            }
            None => {
                let r = self.c.query_one(
                    "SELECT COALESCE(SUM(t.value), 0)::text, COUNT(*) FROM appearances a
                     JOIN transactions t ON t.block = a.block AND t.tx_index = a.tx_index
                     WHERE a.address_id = $1 AND a.block BETWEEN $2 AND $3 AND (a.roles & 2) <> 0 AND t.status = 1",
                    &[&a, &rg.lo, &rg.hi],
                )?;
                (n(&r, 0)?, g::<i64>(&r, 1)?)
            }
        };
        let wd = if wds {
            let r = self.c.query_one(
                "SELECT COALESCE(SUM(amount_gwei), 0)::bigint FROM withdrawals WHERE address_id = $1 AND block BETWEEN $2 AND $3",
                &[&a, &rg.lo, &rg.hi],
            )?;
            json!(gwei(g(&r, 0)?))
        } else {
            Value::Null
        };
        Ok(json!({"total_wei": total.to_string(), "tx_count": cnt, "withdrawals_wei": wd}))
    }

    fn spend_by_counterparty(&mut self, p: &P) -> R {
        let payer = p.addr(0, "payer")?;
        let rg = self.range(p)?;
        let pg = page(p)?;
        let Some(a) = self.aid(&payer)? else { return Ok(json!({"items": [], "next_cursor": null})) };
        let mut list: Vec<(i64, U256, i64, i64)> = self
            .c
            .query(
                "SELECT t.to_id, SUM(t.value)::text, COUNT(*), MAX(t.block) FROM appearances a
                 JOIN transactions t ON t.block = a.block AND t.tx_index = a.tx_index
                 WHERE a.address_id = $1 AND a.block BETWEEN $2 AND $3 AND (a.roles & 1) <> 0
                   AND t.status = 1 AND t.to_id IS NOT NULL
                 GROUP BY t.to_id",
                &[&a, &rg.lo, &rg.hi],
            )?
            .iter()
            .map(|r| Ok((g(r, 0)?, n(r, 1)?, g(r, 2)?, g(r, 3)?)))
            .collect::<Result<_, ApiErr>>()?;
        list.sort_by(|x, y| y.1.cmp(&x.1).then(y.3.cmp(&x.3)));
        let off = pg.offset().max(0) as usize;
        let total = list.len();
        let page: Vec<_> = list.into_iter().skip(off).take(pg.limit as usize).collect();
        let addrs = self.addrs_of(&page.iter().map(|x| x.0).collect::<Vec<_>>())?;
        let seen = self.seen_many(&page.iter().map(|x| x.3).collect::<Vec<_>>())?;
        let mut items = Vec::new();
        for (to, wei, cnt, last) in page {
            items.push(json!({"to": addrs[&to], "total_wei": wei.to_string(), "tx_count": cnt, "last_seen": seen[&last]}));
        }
        let end = off + items.len();
        Ok(json!({"items": items, "next_cursor": (end < total).then(|| cursor_str(0, end as i64))}))
    }

    fn would_exceed(&mut self, p: &P) -> R {
        let payer = p.addr(0, "payer")?;
        let cap = p.u256(1, "cap_wei")?;
        let amount = p.u256(2, "amount_wei")?;
        let to = p.o_addr("to")?;
        let rg = range(self.c, p, self.heads, Some(604_800))?;
        let current = match self.aid(&payer)? {
            None => U256::ZERO,
            Some(_) if rg.is_empty() => U256::ZERO,
            Some(a) => match to {
                None => self.sent_totals(a, None, rg)?.0,
                Some(t) => match self.aid(&t)? {
                    None => U256::ZERO,
                    Some(tid) => self.sent_totals(a, Some(tid), rg)?.0,
                },
            },
        };
        let after = current.saturating_add(amount);
        Ok(json!({"exceeds": after > cap, "current_wei": current.to_string(), "after_wei": after.to_string(),
                  "remaining_wei": cap.saturating_sub(current).to_string(), "from_block": rg.lo, "to_block": rg.hi}))
    }

    // ---------- 4. transactions ----------

    fn tx(&mut self, p: &P) -> R {
        let h = p.hash(0, "hash")?;
        let h: &[u8] = &h[..];
        let sql = format!("{TX_SQL} WHERE t.hash = $1");
        let Some(r) = self.c.query_opt(&sql, &[&h])? else {
            return Ok(Value::Null);
        };
        let mut tx = tx_row(&r)?;
        let (b, ix) = tx_key(&tx);
        let tts = self.rows(&format!("{TT_SQL} WHERE tt.block = $1 AND tt.tx_index = $2 ORDER BY tt.log_index"), &[i(b), i(ix)], tt_row)?;
        tx["token_transfers"] = Value::Array(tts);
        Ok(tx)
    }

    fn tx_by_nonce(&mut self, p: &P) -> R {
        let sender = p.addr(0, "sender")?;
        let nonce = p.int(1, "nonce")?;
        let Some(a) = self.aid(&sender)? else { return Ok(Value::Null) };
        let sql = format!("{TX_SQL} WHERE t.from_id = $1 AND t.nonce = $2");
        Ok(self.c.query_opt(&sql, &[&a, &nonce])?.as_ref().map(tx_row).transpose()?.unwrap_or(Value::Null))
    }

    fn contract_calls(&mut self, p: &P) -> R {
        let contract = p.addr(0, "contract")?;
        let rg = self.range(p)?;
        let pg = page(p)?;
        let empty = json!({"items": [], "next_cursor": null});
        let Some(c) = self.aid(&contract)? else { return Ok(empty) };
        let selector = match p.o_str("selector")? {
            Some(s) => {
                let b = crate::util::unhex(s).map_err(|e| bad(format!("selector: {e}")))?;
                if b.len() != 4 {
                    return Err(bad("selector must be 4 bytes"));
                }
                Some(b)
            }
            None => None,
        };
        let caller = match p.o_addr("caller")? {
            Some(cl) => match self.aid(&cl)? {
                Some(id) => Some(id),
                None => return Ok(empty),
            },
            None => None,
        };
        let (cur, ord) = pg.keyset("t.block", "t.tx_index");
        let mut sql = format!("{TX_SQL} WHERE t.to_id = $1 AND t.block BETWEEN $2 AND $3{cur}{}", status_filter(p, "any", "t.status")?);
        let mut args = vec![i(c), i(rg.lo), i(rg.hi)];
        if let Some(s) = &selector {
            sql += &format!(" AND t.selector = ${}", args.len() + 1);
            args.push(blob(s));
        }
        if let Some(cl) = caller {
            sql += &format!(" AND t.from_id = ${}", args.len() + 1);
            args.push(i(cl));
        }
        sql += &format!(" ORDER BY t.block {ord}, t.tx_index {ord} LIMIT {}", pg.limit + 1);
        let items = self.rows(&sql, &args, tx_row)?;
        let keys = items.iter().map(tx_key).collect();
        Ok(paged(items, keys, &pg))
    }

    // ---------- 5. tokens ----------

    fn token_transfers(&mut self, p: &P) -> R {
        let addr = p.addr(0, "address")?;
        let rg = self.range(p)?;
        let pg = page(p)?;
        let empty = json!({"items": [], "next_cursor": null});
        let Some(a) = self.aid(&addr)? else { return Ok(empty) };
        let dir = p.o_enum("direction", &["in", "out", "any"], "any")?;
        let kind = p.o_int("kind")?;
        if kind.is_some_and(|k| k != 20 && k != 721) {
            return Err(bad("kind must be 20 or 721"));
        }
        let token = match p.o_addr("token")? {
            Some(t) => match self.aid(&t)? {
                Some(id) => Some(id),
                None => return Ok(empty),
            },
            None => None,
        };
        let mask = match dir.as_str() {
            "in" => ROLE_TOKEN_RECIPIENT,
            "out" => ROLE_TOKEN_SENDER,
            _ => ROLE_TOKEN_SENDER | ROLE_TOKEN_RECIPIENT,
        };
        let mut filt = match dir.as_str() {
            "in" => " AND tt.to_id = $1".to_string(),
            "out" => " AND tt.from_id = $1".to_string(),
            _ => " AND (tt.from_id = $1 OR tt.to_id = $1)".to_string(),
        };
        if let Some(tid) = token {
            filt += &format!(" AND tt.token_id = {tid}");
        }
        match kind {
            Some(20) => filt += " AND tt.nft_id IS NULL",
            Some(721) => filt += " AND tt.nft_id IS NOT NULL",
            _ => {}
        }
        // Keyset over (block, log_index) of matching transfers, driven by the address's appearances.
        let (cur, ord) = pg.keyset("tt.block", "tt.log_index");
        let sql = format!(
            "{TT_SQL} JOIN appearances ap ON ap.address_id = $1 AND ap.block = tt.block AND ap.tx_index = tt.tx_index
             WHERE ap.block BETWEEN $2 AND $3 AND (ap.roles & {mask}) <> 0{filt}{cur}
             ORDER BY tt.block {ord}, tt.log_index {ord} LIMIT {}",
            pg.limit + 1
        );
        let items = self.rows(&sql, &[i(a), i(rg.lo), i(rg.hi)], tt_row)?;
        let keys = items.iter().map(|v| (v["block"].as_i64().unwrap_or(0), v["log_index"].as_i64().unwrap_or(0))).collect();
        Ok(paged(items, keys, &pg))
    }

    fn token_activity(&mut self, p: &P) -> R {
        let token = p.addr(0, "token")?;
        let rg = self.range(p)?;
        let pg = page(p)?;
        let Some(t) = self.aid(&token)? else { return Ok(json!({"items": [], "next_cursor": null})) };
        let (cur, ord) = pg.keyset("tt.block", "tt.log_index");
        let sql = format!(
            "{TT_SQL} WHERE tt.token_id = $1 AND tt.block BETWEEN $2 AND $3{cur}
             ORDER BY tt.block {ord}, tt.log_index {ord} LIMIT {}",
            pg.limit + 1
        );
        let items = self.rows(&sql, &[i(t), i(rg.lo), i(rg.hi)], tt_row)?;
        let keys = items.iter().map(|v| (v["block"].as_i64().unwrap_or(0), v["log_index"].as_i64().unwrap_or(0))).collect();
        Ok(paged(items, keys, &pg))
    }

    fn token_info(&mut self, p: &P) -> R {
        let token = p.addr(0, "token")?;
        let Some(t) = self.aid(&token)? else { return Ok(Value::Null) };
        let Some(r) = self.c.query_opt(
            "SELECT kind, name, symbol, decimals, first_block, transfer_count, meta_checked FROM tokens WHERE token_id = $1",
            &[&t],
        )?
        else {
            return Ok(Value::Null);
        };
        let (kind, name, symbol, decimals): (i64, Option<String>, Option<String>, Option<i64>) = (g(&r, 0)?, g(&r, 1)?, g(&r, 2)?, g(&r, 3)?);
        let (first, count, checked): (i64, i64, bool) = (g(&r, 4)?, g(&r, 5)?, g(&r, 6)?);
        Ok(json!({"token": addr_str(&token), "kind": kind, "name": name, "symbol": symbol, "decimals": decimals,
                  "first_seen": self.seen(Some(first))?, "transfer_count": count, "metadata_loaded": checked}))
    }

    fn token_balance(&mut self, p: &P) -> R {
        let token = p.addr(0, "token")?;
        let addr = p.addr(1, "address")?;
        let rg = self.range(p)?;
        let (Some(t), Some(a)) = (self.aid(&token)?, self.aid(&addr)?) else {
            return Ok(json!({"balance": "0", "decimals": null, "kind": null, "as_of_block": rg.hi, "consistent": true}));
        };
        let (kind, decimals): (Option<i64>, Option<i64>) = match self.c.query_opt("SELECT kind, decimals FROM tokens WHERE token_id = $1", &[&t])? {
            Some(r) => (Some(g(&r, 0)?), g(&r, 1)?),
            None => (None, None),
        };
        let rows = self.c.query(
            "SELECT tt.from_id, tt.to_id, tt.amount::text, tt.nft_id::text FROM appearances ap
             JOIN token_transfers tt ON tt.block = ap.block AND tt.tx_index = ap.tx_index
             WHERE ap.address_id = $2 AND ap.block <= $3 AND (ap.roles & 24) <> 0
               AND tt.token_id = $1 AND (tt.from_id = $2 OR tt.to_id = $2)",
            &[&t, &a, &rg.hi],
        )?;
        let (mut inc, mut out) = (U256::ZERO, U256::ZERO);
        for r in &rows {
            let (from, to): (i64, i64) = (g(r, 0)?, g(r, 1)?);
            let v = n_opt(r, 2)?.unwrap_or(U256::from(1u64)); // NFT: count tokens
            if to == a {
                inc += v;
            }
            if from == a {
                out += v;
            }
        }
        Ok(json!({"balance": inc.saturating_sub(out).to_string(), "decimals": decimals, "kind": kind,
                  "as_of_block": rg.hi, "consistent": inc >= out}))
    }

    fn top_tokens(&mut self, p: &P) -> R {
        let rg = self.range(p)?;
        let pg = page(p)?;
        let sort = p.o_enum("sort", &["transfers", "unique_recipients"], "transfers")?;
        let kind = p.o_int("kind")?;
        let kind_filter = match kind {
            Some(20) => " AND tt.nft_id IS NULL",
            Some(721) => " AND tt.nft_id IS NOT NULL",
            Some(_) => return Err(bad("kind must be 20 or 721")),
            None => "",
        };
        let order = if sort == "transfers" { "2 DESC, 3 DESC" } else { "3 DESC, 2 DESC" };
        let sql = format!(
            "SELECT x.token_id, x.n, x.u, k.symbol, k.kind, a.addr FROM (
                 SELECT tt.token_id, COUNT(*) AS n, COUNT(DISTINCT tt.to_id) AS u FROM token_transfers tt
                 WHERE tt.block BETWEEN $1 AND $2{kind_filter} GROUP BY tt.token_id ORDER BY {order}, 1 LIMIT $3 OFFSET $4
             ) x JOIN tokens k ON k.token_id = x.token_id JOIN addresses a ON a.id = x.token_id
             ORDER BY {order}, 1"
        );
        let rows = self.c.query(&sql, &[&rg.lo, &rg.hi, &(pg.limit + 1), &pg.offset()])?;
        let more = rows.len() as i64 > pg.limit;
        let mut items = Vec::new();
        for r in rows.iter().take(pg.limit as usize) {
            let (cnt, u, symbol, kind): (i64, i64, Option<String>, i64) = (g(r, 1)?, g(r, 2)?, g(r, 3)?, g(r, 4)?);
            items.push(json!({"token": addr_str(&g::<Vec<u8>>(r, 5)?), "symbol": symbol, "kind": kind, "transfers": cnt, "unique_recipients": u}));
        }
        let end = pg.offset() + items.len() as i64;
        Ok(json!({"items": items, "next_cursor": more.then(|| cursor_str(0, end))}))
    }

    // ---------- 6. gas ----------

    fn fees_paid(&mut self, p: &P) -> R {
        let addr = p.addr(0, "address")?;
        let rg = self.range(p)?;
        let zero = json!({"fees_wei": "0", "tx_count": 0, "avg_gas_price_wei": "0", "avg_gas_used": 0});
        let Some(a) = self.aid(&addr)? else { return Ok(zero) };
        let r = self.c.query_one(
            "SELECT COALESCE(SUM(t.fee), 0)::text, COUNT(*), COALESCE(SUM(t.gas_price), 0)::text,
                    COALESCE(SUM(t.gas_used), 0)::bigint FROM appearances a
             JOIN transactions t ON t.block = a.block AND t.tx_index = a.tx_index
             WHERE a.address_id = $1 AND a.block BETWEEN $2 AND $3 AND (a.roles & 1) <> 0",
            &[&a, &rg.lo, &rg.hi],
        )?;
        let (fee, cnt, price_sum, gas_sum): (U256, i64, U256, i64) = (n(&r, 0)?, g(&r, 1)?, n(&r, 2)?, g(&r, 3)?);
        if cnt == 0 {
            return Ok(zero);
        }
        Ok(json!({"fees_wei": fee.to_string(), "tx_count": cnt,
                  "avg_gas_price_wei": (price_sum / U256::from(cnt as u64)).to_string(),
                  "avg_gas_used": gas_sum / cnt}))
    }

    fn gas_price_stats(&mut self, p: &P) -> R {
        let explicit = ["from_block", "to_block", "from_time", "to_time", "window_secs"].iter().any(|k| p.has(k));
        let mut rg = self.range(p)?;
        if !explicit {
            let last = p.o_int("last_n_blocks")?.unwrap_or(100).clamp(1, 50_000);
            rg.lo = (rg.hi - last + 1).max(0);
        }
        if rg.hi - rg.lo > 200_000 {
            return Err(bad("range too large for gas stats (max 200000 blocks)"));
        }
        let pcts: Vec<i64> = match p.o_list("percentiles")? {
            Some(l) => l.iter().map(|v| v.as_i64().ok_or_else(|| bad("percentiles must be integers"))).collect::<Result<_, _>>()?,
            None => vec![10, 50, 90],
        };
        if pcts.iter().any(|&x| !(0..=100).contains(&x)) {
            return Err(bad("percentiles must be within 0..=100"));
        }
        let mut prices = Vec::new();
        let mut tips = Vec::new();
        for r in &self.c.query("SELECT gas_price, priority_fee FROM transactions WHERE block BETWEEN $1 AND $2", &[&rg.lo, &rg.hi])? {
            prices.push(g::<i64>(r, 0)?);
            if let Some(t) = g::<Option<i64>>(r, 1)? {
                tips.push(t);
            }
        }
        prices.sort_unstable();
        tips.sort_unstable();
        let pick = |v: &[i64], pct: i64| -> Value {
            if v.is_empty() {
                return Value::Null;
            }
            let idx = ((pct as f64 / 100.0) * (v.len() - 1) as f64).round() as usize;
            json!(v[idx].to_string())
        };
        let mut eff = serde_json::Map::new();
        let mut tip = serde_json::Map::new();
        for &x in &pcts {
            eff.insert(format!("p{x}"), pick(&prices, x));
            tip.insert(format!("p{x}"), pick(&tips, x));
        }
        let r = self.c.query_one(
            "SELECT AVG(base_fee)::float8, (SELECT base_fee FROM blocks WHERE number = $2) FROM blocks WHERE number BETWEEN $1 AND $2",
            &[&rg.lo, &rg.hi],
        )?;
        let (avg_base, latest_base): (Option<f64>, Option<i64>) = (g(&r, 0)?, g(&r, 1)?);
        Ok(json!({"from_block": rg.lo, "to_block": rg.hi, "tx_count": prices.len(),
                  "effective_price_wei": eff, "priority_fee_wei": tip,
                  "base_fee_wei": {"avg": avg_base.map(|v| (v.round() as i64).to_string()), "latest": latest_base.map(|v| v.to_string())}}))
    }

    fn most_expensive_tx(&mut self, p: &P) -> R {
        let rg = self.range(p)?;
        let rows = match p.o_addr("address")? {
            Some(addr) => {
                let Some(a) = self.aid(&addr)? else { return Ok(Value::Null) };
                self.c.query(
                    "SELECT t.block, t.tx_index, t.fee::text FROM appearances a
                     JOIN transactions t ON t.block = a.block AND t.tx_index = a.tx_index
                     WHERE a.address_id = $1 AND a.block BETWEEN $2 AND $3 AND (a.roles & 1) <> 0",
                    &[&a, &rg.lo, &rg.hi],
                )?
            }
            None => self.c.query("SELECT block, tx_index, fee::text FROM transactions WHERE block BETWEEN $1 AND $2", &[&rg.lo, &rg.hi])?,
        };
        let candidates: Vec<(i64, i64, U256)> =
            rows.iter().map(|r| Ok((g(r, 0)?, g(r, 1)?, n(r, 2)?))).collect::<Result<_, ApiErr>>()?;
        let best = candidates.into_iter().max_by(|x, y| x.2.cmp(&y.2).then((y.0, y.1).cmp(&(x.0, x.1))));
        match best {
            Some((b, ix, _)) => Ok(self.tx_at(b, ix)?.unwrap_or(Value::Null)),
            None => Ok(Value::Null),
        }
    }

    // ---------- 7. blocks & network ----------

    fn block_at_time(&mut self, p: &P) -> R {
        let ts = p.int(0, "timestamp")?;
        let r = self.c.query_opt("SELECT number, ts FROM blocks WHERE ts <= $1 ORDER BY ts DESC, number DESC LIMIT 1", &[&ts])?;
        Ok(match r {
            Some(r) => json!({"block": g::<i64>(&r, 0)?, "timestamp": g::<i64>(&r, 1)?}),
            None => Value::Null,
        })
    }

    fn block(&mut self, p: &P) -> R {
        let num = p.int(0, "number")?;
        let Some(r) = self.c.query_opt(
            "SELECT b.number, b.hash, b.parent_hash, b.ts, m.addr, b.gas_used, b.gas_limit, b.base_fee, b.blob_gas_used,
                    b.tx_count, b.withdrawal_count
             FROM blocks b JOIN addresses m ON m.id = b.miner_id WHERE b.number = $1",
            &[&num],
        )?
        else {
            return Ok(Value::Null);
        };
        Ok(json!({
            "number": g::<i64>(&r, 0)?, "hash": hex_str(&g::<Vec<u8>>(&r, 1)?),
            "parent_hash": hex_str(&g::<Vec<u8>>(&r, 2)?), "timestamp": g::<i64>(&r, 3)?,
            "miner": addr_str(&g::<Vec<u8>>(&r, 4)?), "gas_used": g::<i64>(&r, 5)?,
            "gas_limit": g::<i64>(&r, 6)?, "base_fee_wei": g::<Option<i64>>(&r, 7)?.map(|v| v.to_string()),
            "blob_gas_used": g::<Option<i64>>(&r, 8)?, "tx_count": g::<i64>(&r, 9)?,
            "withdrawal_count": g::<i64>(&r, 10)?,
        }))
    }

    fn network_daily(&mut self, p: &P) -> R {
        let (d0, d1) = self.day_window(p, 30)?;
        let rows = self.c.query(
            "SELECT nd.day, nd.blocks, nd.tx_count, nd.tx_failed, nd.gas_used, nd.fee_wei::text, nd.burned_wei::text,
                    nd.new_addresses, nd.new_contracts, (SELECT COUNT(*) FROM address_daily a WHERE a.day = nd.day)
             FROM network_daily nd WHERE nd.day BETWEEN $1 AND $2 ORDER BY nd.day",
            &[&d0, &d1],
        )?;
        let out = rows
            .iter()
            .map(|r| {
                Ok(json!({
                    "day": day_str(g(r, 0)?), "blocks": g::<i64>(r, 1)?, "tx_count": g::<i64>(r, 2)?,
                    "tx_failed": g::<i64>(r, 3)?, "gas_used": g::<i64>(r, 4)?,
                    "fees_wei": dec(r, 5)?, "burned_wei": dec(r, 6)?,
                    "new_addresses": g::<i64>(r, 7)?, "new_contracts": g::<i64>(r, 8)?,
                    "active_addresses": g::<i64>(r, 9)?,
                }))
            })
            .collect::<Result<Vec<_>, ApiErr>>()?;
        Ok(Value::Array(out))
    }

    fn top_addresses(&mut self, p: &P) -> R {
        let (d0, d1) = self.day_window(p, 7)?;
        let pg = page(p)?;
        let by = p.o_enum("by", &["txs", "sent", "received", "fees"], "txs")?;
        let col = match by.as_str() {
            "sent" => 2,
            "received" => 3,
            "fees" => 4,
            _ => 1,
        };
        let rows = self.c.query(
            "SELECT address_id, SUM(tx_out + tx_in + tx_failed)::text, SUM(wei_out)::text, SUM(wei_in)::text, SUM(fee_wei)::text
             FROM address_daily WHERE day BETWEEN $1 AND $2 GROUP BY address_id",
            &[&d0, &d1],
        )?;
        let mut list: Vec<(i64, U256)> = rows.iter().map(|r| Ok((g(r, 0)?, n(r, col)?))).collect::<Result<_, ApiErr>>()?;
        list.retain(|x| !x.1.is_zero());
        list.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(&y.0)));
        let off = pg.offset().max(0) as usize;
        let total = list.len();
        let page: Vec<_> = list.into_iter().skip(off).take(pg.limit as usize).collect();
        let addrs = self.addrs_of(&page.iter().map(|x| x.0).collect::<Vec<_>>())?;
        let items: Vec<Value> = page.into_iter().map(|(a, v)| json!({"address": addrs[&a], "value": v.to_string()})).collect();
        let end = off + items.len();
        Ok(json!({"by": by, "from_day": day_str(d0), "to_day": day_str(d1), "items": items,
                  "next_cursor": (end < total).then(|| cursor_str(0, end as i64))}))
    }

    fn new_contracts(&mut self, p: &P) -> R {
        let rg = self.range(p)?;
        let pg = page(p)?;
        let mut args = vec![i(rg.lo), i(rg.hi)];
        let mut extra = String::new();
        if let Some(cr) = p.o_addr("creator")? {
            let Some(id) = self.aid(&cr)? else { return Ok(json!({"items": [], "next_cursor": null})) };
            extra = " AND t.from_id = $3".into();
            args.push(i(id));
        }
        let (cur, ord) = pg.keyset("t.block", "t.tx_index");
        let sql = format!(
            "SELECT ca.addr, fa.addr, t.hash, t.block, b.ts, t.tx_index FROM transactions t
             JOIN addresses ca ON ca.id = t.created_id JOIN addresses fa ON fa.id = t.from_id
             JOIN blocks b ON b.number = t.block
             WHERE t.created_id IS NOT NULL AND t.block BETWEEN $1 AND $2{extra}{cur}
             ORDER BY t.block {ord}, t.tx_index {ord} LIMIT {}",
            pg.limit + 1
        );
        let mut keys = Vec::new();
        let mut items = Vec::new();
        for r in &self.q(&sql, &args)? {
            items.push(json!({"contract": addr_str(&g::<Vec<u8>>(r, 0)?), "creator": addr_str(&g::<Vec<u8>>(r, 1)?),
                              "tx_hash": hex_str(&g::<Vec<u8>>(r, 2)?), "block": g::<i64>(r, 3)?, "timestamp": g::<i64>(r, 4)?}));
            keys.push((g::<i64>(r, 3)?, g::<i64>(r, 5)?));
        }
        Ok(paged(items, keys, &pg))
    }

    /// Transactions of one block, by position (primary key range scan).
    fn block_transactions(&mut self, p: &P) -> R {
        let number = p.int(0, "number")?;
        let pg = page(p)?;
        let (cur, ord) = pg.keyset("t.block", "t.tx_index");
        let sql = format!("{TX_SQL} WHERE t.block = $1{cur} ORDER BY t.block {ord}, t.tx_index {ord} LIMIT {}", pg.limit + 1);
        let items = self.rows(&sql, &[i(number)], tx_row)?;
        let keys = items.iter().map(tx_key).collect();
        Ok(paged(items, keys, &pg))
    }

    // ---------- 8. operations ----------

    fn sync_status(&mut self) -> R {
        let last: Option<(i64, i64)> = match self.c.query_opt("SELECT number, ts FROM blocks ORDER BY number DESC LIMIT 1", &[])? {
            Some(r) => Some((g(&r, 0)?, g(&r, 1)?)),
            None => None,
        };
        let h = self.heads;
        let indexed = last.map(|l| l.0);
        let behind = indexed.map(|b| h.head.saturating_sub(b.max(0) as u64));
        let reorg = self.sh.last_reorg.lock().ok().and_then(|g| *g);
        Ok(json!({
            "chain_id": self.chain_id,
            "indexed_block": indexed,
            "node_head": h.head,
            "safe_block": h.safe,
            "finalized_block": h.finalized,
            "blocks_behind": behind,
            "backfill_done": behind.is_some_and(|b| b <= 2),
            "seconds_since_last_block": last.map(|l| now() - l.1),
            "last_reorg": reorg.map(|r| json!({"at": r.at, "depth": r.depth, "fork_block": r.fork_block})),
        }))
    }

    fn stats(&mut self) -> R {
        let r = self.c.query_one(
            "SELECT (SELECT COUNT(*) FROM addresses), (SELECT COUNT(*) FROM blocks), (SELECT COUNT(*) FROM transactions),
                    (SELECT COUNT(*) FROM token_transfers), (SELECT COUNT(*) FROM tokens), (SELECT COUNT(*) FROM withdrawals),
                    (SELECT COALESCE(SUM(pg_total_relation_size(c.oid)), 0)::bigint FROM pg_class c
                       JOIN pg_namespace ns ON ns.oid = c.relnamespace
                      WHERE ns.nspname = current_schema() AND c.relkind = 'r')",
            &[],
        )?;
        Ok(json!({
            "chain_id": self.chain_id,
            "addresses": g::<i64>(&r, 0)?,
            "blocks": g::<i64>(&r, 1)?,
            "transactions": g::<i64>(&r, 2)?,
            "token_transfers": g::<i64>(&r, 3)?,
            "tokens": g::<i64>(&r, 4)?,
            "withdrawals": g::<i64>(&r, 5)?,
            "db_bytes": g::<i64>(&r, 6)?,
            "schema_version": crate::db::SCHEMA_VERSION,
            "cache": self.sh.cache.stats(),
        }))
    }
}

fn tx_key(v: &Value) -> (i64, i64) {
    (v["block"].as_i64().unwrap_or(0), v["tx_index"].as_i64().unwrap_or(0))
}

fn activity_item(roles: i64, tx: Value, tts: Vec<Value>) -> Value {
    let mut names = Vec::new();
    for (bit, name) in [
        (ROLE_SENDER, "sender"),
        (ROLE_RECIPIENT, "recipient"),
        (ROLE_CREATED, "created"),
        (ROLE_TOKEN_SENDER, "token_sender"),
        (ROLE_TOKEN_RECIPIENT, "token_recipient"),
        (ROLE_TOKEN_CONTRACT, "token_contract"),
    ] {
        if roles & bit != 0 {
            names.push(name);
        }
    }
    let out = roles & (ROLE_SENDER | ROLE_TOKEN_SENDER) != 0;
    let inn = roles & (ROLE_RECIPIENT | ROLE_TOKEN_RECIPIENT | ROLE_CREATED) != 0;
    let direction = match (out, inn) {
        (true, true) => "self",
        (true, false) => "out",
        (false, true) => "in",
        _ => "other",
    };
    json!({"kind": "tx", "roles": names, "direction": direction, "tx": tx, "token_transfers": tts})
}
