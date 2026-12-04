//! Single writer: one Postgres transaction per batch of blocks.
//!
//! Rows are built in Rust and sent as arrays (`INSERT … SELECT FROM UNNEST(…)`), so a batch costs about a
//! dozen round trips however many transactions it holds.

use std::collections::{BTreeMap, HashMap};

use alloy_primitives::U256;

use super::fetch::BlockData;
use crate::db::{meta_get, meta_set, open_writer, Conn};
use crate::state::{Heads, ReorgInfo};
use crate::util::{day_of, Addr};

pub const ROLE_SENDER: i64 = 1;
pub const ROLE_RECIPIENT: i64 = 2;
pub const ROLE_CREATED: i64 = 4;
pub const ROLE_TOKEN_SENDER: i64 = 8;
pub const ROLE_TOKEN_RECIPIENT: i64 = 16;
pub const ROLE_TOKEN_CONTRACT: i64 = 32;

const INTERN_CACHE_MAX: usize = 2_000_000;

pub struct Writer {
    pub conn: Conn,
    pub ids: HashMap<Addr, i64>,
}

impl Writer {
    pub fn open(url: &str, chain_id: u64, reader_role: Option<&str>) -> anyhow::Result<Self> {
        Ok(Writer { conn: open_writer(url, chain_id, reader_role)?, ids: HashMap::new() })
    }

    pub fn last_block(&mut self) -> anyhow::Result<Option<u64>> {
        Ok(meta_get(&mut self.conn, "last_block")?.and_then(|v| v.parse().ok()))
    }

    pub fn block_hash(&mut self, n: u64) -> anyhow::Result<Option<Vec<u8>>> {
        Ok(self.conn.query_opt("SELECT hash FROM blocks WHERE number = $1", &[&(n as i64)])?.map(|r| r.get(0)))
    }

    /// Record the node's head, safe and finalized blocks, so readers in other processes (the GraphQL
    /// service) see the same sync state as the indexer's own API.
    pub fn save_heads(&mut self, h: Heads) -> anyhow::Result<()> {
        let (head, safe, fin, at) =
            (h.head.to_string(), h.safe.to_string(), h.finalized.to_string(), crate::util::now().to_string());
        self.conn.execute(
            "INSERT INTO meta (k, v) VALUES ('node_head', $1), ('safe_block', $2), ('finalized_block', $3), ('heads_at', $4)
             ON CONFLICT (k) DO UPDATE SET v = excluded.v",
            &[&head, &safe, &fin, &at],
        )?;
        Ok(())
    }

    /// Record the last reorg (as JSON) for readers in other processes.
    pub fn save_reorg(&mut self, r: ReorgInfo) -> anyhow::Result<()> {
        let v = serde_json::json!({"at": r.at, "depth": r.depth, "fork_block": r.fork_block}).to_string();
        meta_set(&mut self.conn, "last_reorg", &v)?;
        Ok(())
    }

    /// Write blocks (contiguous, ascending) atomically with rollups and the cursor.
    pub fn write_batch(&mut self, blocks: &[BlockData]) -> anyhow::Result<()> {
        if blocks.is_empty() {
            return Ok(());
        }
        if self.ids.len() > INTERN_CACHE_MAX {
            self.ids.clear();
        }
        let mut cache = std::mem::take(&mut self.ids);
        let res = self.conn.tx(|c| write_blocks(c, &mut cache, blocks));
        match res {
            Ok(()) => {
                self.ids = cache;
                Ok(())
            }
            Err(e) => {
                // ids interned inside the rolled-back transaction must not survive
                self.ids.clear();
                Err(e)
            }
        }
    }
}

/// Every address of the batch in first-use order (miner, tx from/to/created, transfer token/from/to,
/// withdrawal), with the block it first appears in.
fn addresses_in_order(blocks: &[BlockData]) -> Vec<(Addr, u64)> {
    let mut seen: HashMap<Addr, ()> = HashMap::new();
    let mut out = Vec::new();
    let mut push = |a: Addr, n: u64| {
        if seen.insert(a, ()).is_none() {
            out.push((a, n));
        }
    };
    for b in blocks {
        push(b.miner, b.number);
        for t in &b.txs {
            push(t.from, b.number);
            if let Some(a) = t.to {
                push(a, b.number);
            }
            if let Some(a) = t.created {
                push(a, b.number);
            }
        }
        for x in &b.transfers {
            push(x.token, b.number);
            push(x.from, b.number);
            push(x.to, b.number);
        }
        for w in &b.withdrawals {
            push(w.address, b.number);
        }
    }
    out
}

/// Resolve every address of the batch to its id, inserting new ones (ids follow first-use order).
/// New addresses are counted on the day of the block that introduced them.
fn intern(
    c: &mut Conn,
    ids: &mut HashMap<Addr, i64>,
    blocks: &[BlockData],
    roll: &mut Rollups,
) -> anyhow::Result<()> {
    let day_of_block: HashMap<u64, i64> = blocks.iter().map(|b| (b.number, day_of(b.ts as i64))).collect();
    let todo: Vec<(Addr, u64)> = addresses_in_order(blocks).into_iter().filter(|(a, _)| !ids.contains_key(a)).collect();
    if todo.is_empty() {
        return Ok(());
    }
    let wanted: Vec<Vec<u8>> = todo.iter().map(|(a, _)| a.to_vec()).collect();
    for r in c.query("SELECT addr, id FROM addresses WHERE addr = ANY($1)", &[&wanted])? {
        let a: Vec<u8> = r.get(0);
        if let Ok(a) = <Addr>::try_from(a.as_slice()) {
            ids.insert(a, r.get(1));
        }
    }
    let new: Vec<(Addr, u64)> = todo.into_iter().filter(|(a, _)| !ids.contains_key(a)).collect();
    if new.is_empty() {
        return Ok(());
    }
    let addrs: Vec<Vec<u8>> = new.iter().map(|(a, _)| a.to_vec()).collect();
    let firsts: Vec<i64> = new.iter().map(|(_, n)| *n as i64).collect();
    let rows = c.query(
        "INSERT INTO addresses (addr, first_block)
         SELECT a, f FROM UNNEST($1::bytea[], $2::bigint[]) WITH ORDINALITY AS u(a, f, o) ORDER BY o
         RETURNING addr, id",
        &[&addrs, &firsts],
    )?;
    for r in rows {
        let a: Vec<u8> = r.get(0);
        if let Ok(a) = <Addr>::try_from(a.as_slice()) {
            ids.insert(a, r.get(1));
        }
    }
    for (_, n) in &new {
        roll.net(day_of_block[n]).new_addresses += 1;
    }
    Ok(())
}

fn write_blocks(c: &mut Conn, ids: &mut HashMap<Addr, i64>, blocks: &[BlockData]) -> anyhow::Result<()> {
    let mut roll = Rollups::default();
    intern(c, ids, blocks, &mut roll)?;
    let id = |a: &Addr| ids[a];

    // (address_id, block, tx_index) -> roles
    let mut appearances: BTreeMap<(i64, i64, i64), i64> = BTreeMap::new();
    // token_id -> (kind, first_block, transfer count)
    let mut tokens: BTreeMap<i64, (i64, i64, i64)> = BTreeMap::new();
    let mut created_ids: Vec<i64> = Vec::new();

    let mut bk = BlockCols::default();
    let mut tx = TxCols::default();
    let mut tt = TransferCols::default();
    let mut wd = WithdrawalCols::default();

    for b in blocks {
        let n = b.number as i64;
        let day = day_of(b.ts as i64);
        bk.number.push(n);
        bk.hash.push(b.hash.to_vec());
        bk.parent.push(b.parent_hash.to_vec());
        bk.ts.push(b.ts as i64);
        bk.miner.push(id(&b.miner));
        bk.gas_used.push(b.gas_used as i64);
        bk.gas_limit.push(b.gas_limit as i64);
        bk.base_fee.push(b.base_fee.map(clamp_i64));
        bk.blob_gas.push(b.blob_gas_used.map(|v| v as i64));
        bk.tx_count.push(b.txs.len() as i64);
        bk.wd_count.push(b.withdrawals.len() as i64);
        roll.add_block(day, b.gas_used, b.base_fee);

        for t in &b.txs {
            let from = id(&t.from);
            let to = t.to.as_ref().map(id);
            let created = t.created.as_ref().map(id);
            let fee = t.fee();
            tx.block.push(n);
            tx.index.push(t.index as i64);
            tx.hash.push(t.hash.to_vec());
            tx.from.push(from);
            tx.to.push(to);
            tx.created.push(created);
            tx.nonce.push(t.nonce as i64);
            tx.value.push(t.value.to_string());
            tx.ty.push(t.ty as i64);
            tx.gas_used.push(t.gas_used as i64);
            tx.gas_price.push(clamp_i64(t.gas_price));
            tx.priority.push(t.priority_fee.map(clamp_i64));
            tx.fee.push(fee.to_string());
            tx.status.push(t.success as i64);
            tx.selector.push(t.selector.as_ref().map(|s| s.to_vec()));
            let k = |a| (a, n, t.index as i64);
            *appearances.entry(k(from)).or_default() |= ROLE_SENDER;
            if let Some(to) = to {
                *appearances.entry(k(to)).or_default() |= ROLE_RECIPIENT;
            }
            if let Some(cid) = created {
                *appearances.entry(k(cid)).or_default() |= ROLE_CREATED;
                created_ids.push(cid);
            }
            roll.add_tx(day, n, from, to, created.is_some(), t.value, fee, t.success);
        }

        for x in &b.transfers {
            let (token, from, to) = (id(&x.token), id(&x.from), id(&x.to));
            tt.block.push(n);
            tt.log_index.push(x.log_index as i64);
            tt.tx_index.push(x.tx_index as i64);
            tt.token.push(token);
            tt.from.push(from);
            tt.to.push(to);
            tt.amount.push(x.amount.map(|v| v.to_string()));
            tt.nft.push(x.nft_id.map(|v| v.to_string()));
            let k = |a| (a, n, x.tx_index as i64);
            *appearances.entry(k(from)).or_default() |= ROLE_TOKEN_SENDER;
            *appearances.entry(k(to)).or_default() |= ROLE_TOKEN_RECIPIENT;
            *appearances.entry(k(token)).or_default() |= ROLE_TOKEN_CONTRACT;
            let e = tokens.entry(token).or_insert((x.kind(), n, 0));
            e.2 += 1;
            roll.add_transfer(day, from, to);
        }

        for w in &b.withdrawals {
            let a = id(&w.address);
            wd.block.push(n);
            wd.idx.push(w.position as i64);
            wd.validator.push(w.validator as i64);
            wd.address.push(a);
            wd.gwei.push(w.amount_gwei as i64);
            roll.add_withdrawal(day, a, w.amount_gwei);
        }
    }

    c.execute(
        "INSERT INTO blocks (number, hash, parent_hash, ts, miner_id, gas_used, gas_limit, base_fee,
                             blob_gas_used, tx_count, withdrawal_count)
         SELECT * FROM UNNEST($1::bigint[], $2::bytea[], $3::bytea[], $4::bigint[], $5::bigint[], $6::bigint[],
                              $7::bigint[], $8::bigint[], $9::bigint[], $10::bigint[], $11::bigint[])",
        &[&bk.number, &bk.hash, &bk.parent, &bk.ts, &bk.miner, &bk.gas_used, &bk.gas_limit, &bk.base_fee, &bk.blob_gas, &bk.tx_count, &bk.wd_count],
    )?;
    if !tx.block.is_empty() {
        c.execute(
            "INSERT INTO transactions (block, tx_index, hash, from_id, to_id, created_id, nonce, value, tx_type,
                                       gas_used, gas_price, priority_fee, fee, status, selector)
             SELECT b, i, h, f, t, cr, nc, v::numeric, ty, gu, gp, pf, fe::numeric, st, se
             FROM UNNEST($1::bigint[], $2::bigint[], $3::bytea[], $4::bigint[], $5::bigint[], $6::bigint[], $7::bigint[],
                         $8::text[], $9::bigint[], $10::bigint[], $11::bigint[], $12::bigint[], $13::text[], $14::bigint[],
                         $15::bytea[])
                  AS u(b, i, h, f, t, cr, nc, v, ty, gu, gp, pf, fe, st, se)",
            &[
                &tx.block, &tx.index, &tx.hash, &tx.from, &tx.to, &tx.created, &tx.nonce, &tx.value, &tx.ty, &tx.gas_used,
                &tx.gas_price, &tx.priority, &tx.fee, &tx.status, &tx.selector,
            ],
        )?;
    }
    if !created_ids.is_empty() {
        c.execute("UPDATE addresses SET is_contract = TRUE WHERE id = ANY($1)", &[&created_ids])?;
    }
    if !tt.block.is_empty() {
        c.execute(
            "INSERT INTO token_transfers (block, log_index, tx_index, token_id, from_id, to_id, amount, nft_id)
             SELECT b, l, i, k, f, t, a::numeric, n::numeric
             FROM UNNEST($1::bigint[], $2::bigint[], $3::bigint[], $4::bigint[], $5::bigint[], $6::bigint[],
                         $7::text[], $8::text[]) AS u(b, l, i, k, f, t, a, n)",
            &[&tt.block, &tt.log_index, &tt.tx_index, &tt.token, &tt.from, &tt.to, &tt.amount, &tt.nft],
        )?;
    }
    if !wd.block.is_empty() {
        c.execute(
            "INSERT INTO withdrawals (block, idx, validator, address_id, amount_gwei)
             SELECT * FROM UNNEST($1::bigint[], $2::bigint[], $3::bigint[], $4::bigint[], $5::bigint[])",
            &[&wd.block, &wd.idx, &wd.validator, &wd.address, &wd.gwei],
        )?;
    }
    if !appearances.is_empty() {
        let (mut a, mut b, mut i, mut r) = (vec![], vec![], vec![], vec![]);
        for ((x, y, z), roles) in &appearances {
            a.push(*x);
            b.push(*y);
            i.push(*z);
            r.push(*roles);
        }
        c.execute(
            "INSERT INTO appearances (address_id, block, tx_index, roles)
             SELECT * FROM UNNEST($1::bigint[], $2::bigint[], $3::bigint[], $4::bigint[])
             ON CONFLICT (address_id, block, tx_index) DO UPDATE SET roles = appearances.roles | excluded.roles",
            &[&a, &b, &i, &r],
        )?;
    }
    if !tokens.is_empty() {
        let (mut t, mut k, mut f, mut n) = (vec![], vec![], vec![], vec![]);
        for (token, (kind, first, count)) in &tokens {
            t.push(*token);
            k.push(*kind);
            f.push(*first);
            n.push(*count);
        }
        c.execute(
            "INSERT INTO tokens (token_id, kind, first_block, transfer_count)
             SELECT * FROM UNNEST($1::bigint[], $2::bigint[], $3::bigint[], $4::bigint[])
             ON CONFLICT (token_id) DO UPDATE SET transfer_count = tokens.transfer_count + excluded.transfer_count",
            &[&t, &k, &f, &n],
        )?;
    }
    roll.apply(c, true)?;

    let last = blocks.last().expect("non-empty");
    meta_set(c, "last_block", &last.number.to_string())?;
    Ok(())
}

#[derive(Default)]
struct BlockCols {
    number: Vec<i64>,
    hash: Vec<Vec<u8>>,
    parent: Vec<Vec<u8>>,
    ts: Vec<i64>,
    miner: Vec<i64>,
    gas_used: Vec<i64>,
    gas_limit: Vec<i64>,
    base_fee: Vec<Option<i64>>,
    blob_gas: Vec<Option<i64>>,
    tx_count: Vec<i64>,
    wd_count: Vec<i64>,
}

#[derive(Default)]
struct TxCols {
    block: Vec<i64>,
    index: Vec<i64>,
    hash: Vec<Vec<u8>>,
    from: Vec<i64>,
    to: Vec<Option<i64>>,
    created: Vec<Option<i64>>,
    nonce: Vec<i64>,
    value: Vec<String>,
    ty: Vec<i64>,
    gas_used: Vec<i64>,
    gas_price: Vec<i64>,
    priority: Vec<Option<i64>>,
    fee: Vec<String>,
    status: Vec<i64>,
    selector: Vec<Option<Vec<u8>>>,
}

#[derive(Default)]
struct TransferCols {
    block: Vec<i64>,
    log_index: Vec<i64>,
    tx_index: Vec<i64>,
    token: Vec<i64>,
    from: Vec<i64>,
    to: Vec<i64>,
    amount: Vec<Option<String>>,
    nft: Vec<Option<String>>,
}

#[derive(Default)]
struct WithdrawalCols {
    block: Vec<i64>,
    idx: Vec<i64>,
    validator: Vec<i64>,
    address: Vec<i64>,
    gwei: Vec<i64>,
}

pub fn clamp_i64(v: u128) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

// ---------------------------------------------------------------------------
// Rollups. The same code computes deltas at ingest and rebuilds days after a reorg,
// so both paths always agree.

#[derive(Default)]
pub struct AddrDay {
    pub tx_out: i64,
    pub tx_in: i64,
    pub tx_failed: i64,
    pub wei_out: U256,
    pub wei_in: U256,
    pub fee: U256,
    pub wd_count: i64,
    pub wd_gwei: i64,
    pub tt_out: i64,
    pub tt_in: i64,
}

#[derive(Default)]
pub struct NetDay {
    pub blocks: i64,
    pub tx_count: i64,
    pub tx_failed: i64,
    pub gas_used: i64,
    pub fee: U256,
    pub burned: U256,
    pub new_addresses: i64,
    pub new_contracts: i64,
}

pub struct PairDelta {
    pub count: i64,
    pub wei: U256,
    pub first: i64,
    pub last: i64,
}

#[derive(Default)]
pub struct Rollups {
    pub addr: BTreeMap<(i64, i64), AddrDay>,
    pub net: BTreeMap<i64, NetDay>,
    pub pairs: BTreeMap<(i64, i64), PairDelta>,
}

impl Rollups {
    fn ad(&mut self, a: i64, day: i64) -> &mut AddrDay {
        self.addr.entry((a, day)).or_default()
    }

    pub fn net(&mut self, day: i64) -> &mut NetDay {
        self.net.entry(day).or_default()
    }

    pub fn add_block(&mut self, day: i64, gas_used: u64, base_fee: Option<u128>) {
        let n = self.net(day);
        n.blocks += 1;
        n.gas_used += gas_used as i64;
        if let Some(bf) = base_fee {
            n.burned += U256::from(bf) * U256::from(gas_used);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_tx(&mut self, day: i64, block: i64, from: i64, to: Option<i64>, created: bool, value: U256, fee: U256, ok: bool) {
        {
            let f = self.ad(from, day);
            f.fee += fee;
            if ok {
                f.tx_out += 1;
                f.wei_out += value;
            } else {
                f.tx_failed += 1;
            }
        }
        if ok {
            if let Some(to) = to {
                let t = self.ad(to, day);
                t.tx_in += 1;
                t.wei_in += value;
                let p = self.pairs.entry((from, to)).or_insert(PairDelta { count: 0, wei: U256::ZERO, first: block, last: block });
                p.count += 1;
                p.wei += value;
                p.first = p.first.min(block);
                p.last = p.last.max(block);
            }
        }
        let n = self.net(day);
        n.tx_count += 1;
        n.fee += fee;
        if !ok {
            n.tx_failed += 1;
        }
        if created {
            n.new_contracts += 1;
        }
    }

    pub fn add_transfer(&mut self, day: i64, from: i64, to: i64) {
        self.ad(from, day).tt_out += 1;
        self.ad(to, day).tt_in += 1;
    }

    pub fn add_withdrawal(&mut self, day: i64, a: i64, gwei: u64) {
        let d = self.ad(a, day);
        d.wd_count += 1;
        d.wd_gwei += gwei as i64;
    }

    /// Upsert deltas onto the rollup tables.
    #[allow(clippy::type_complexity)]
    pub fn apply(&self, c: &mut Conn, with_pairs: bool) -> anyhow::Result<()> {
        if !self.addr.is_empty() {
            let mut cols: (Vec<i64>, Vec<i64>, Vec<i64>, Vec<i64>, Vec<i64>) = Default::default();
            let mut wei: (Vec<String>, Vec<String>, Vec<String>) = Default::default();
            let mut rest: (Vec<i64>, Vec<i64>, Vec<i64>, Vec<i64>) = Default::default();
            for ((a, day), d) in &self.addr {
                cols.0.push(*a);
                cols.1.push(*day);
                cols.2.push(d.tx_out);
                cols.3.push(d.tx_in);
                cols.4.push(d.tx_failed);
                wei.0.push(d.wei_out.to_string());
                wei.1.push(d.wei_in.to_string());
                wei.2.push(d.fee.to_string());
                rest.0.push(d.wd_count);
                rest.1.push(d.wd_gwei);
                rest.2.push(d.tt_out);
                rest.3.push(d.tt_in);
            }
            c.execute(
                "INSERT INTO address_daily AS x (address_id, day, tx_out, tx_in, tx_failed, wei_out, wei_in, fee_wei,
                                                 wd_count, withdrawn_gwei, tt_out, tt_in)
                 SELECT a, d, o, i, f, wo::numeric, wi::numeric, fw::numeric, wc, wg, too, tin
                 FROM UNNEST($1::bigint[], $2::bigint[], $3::bigint[], $4::bigint[], $5::bigint[], $6::text[], $7::text[],
                             $8::text[], $9::bigint[], $10::bigint[], $11::bigint[], $12::bigint[])
                      AS u(a, d, o, i, f, wo, wi, fw, wc, wg, too, tin)
                 ON CONFLICT (address_id, day) DO UPDATE SET
                    tx_out = x.tx_out + excluded.tx_out,
                    tx_in = x.tx_in + excluded.tx_in,
                    tx_failed = x.tx_failed + excluded.tx_failed,
                    wei_out = x.wei_out + excluded.wei_out,
                    wei_in = x.wei_in + excluded.wei_in,
                    fee_wei = x.fee_wei + excluded.fee_wei,
                    wd_count = x.wd_count + excluded.wd_count,
                    withdrawn_gwei = x.withdrawn_gwei + excluded.withdrawn_gwei,
                    tt_out = x.tt_out + excluded.tt_out,
                    tt_in = x.tt_in + excluded.tt_in",
                &[&cols.0, &cols.1, &cols.2, &cols.3, &cols.4, &wei.0, &wei.1, &wei.2, &rest.0, &rest.1, &rest.2, &rest.3],
            )?;
        }
        if !self.net.is_empty() {
            let mut ints: (Vec<i64>, Vec<i64>, Vec<i64>, Vec<i64>, Vec<i64>, Vec<i64>, Vec<i64>) = Default::default();
            let mut wei: (Vec<String>, Vec<String>) = Default::default();
            for (day, n) in &self.net {
                ints.0.push(*day);
                ints.1.push(n.blocks);
                ints.2.push(n.tx_count);
                ints.3.push(n.tx_failed);
                ints.4.push(n.gas_used);
                wei.0.push(n.fee.to_string());
                wei.1.push(n.burned.to_string());
                ints.5.push(n.new_addresses);
                ints.6.push(n.new_contracts);
            }
            c.execute(
                "INSERT INTO network_daily AS x (day, blocks, tx_count, tx_failed, gas_used, fee_wei, burned_wei,
                                                 new_addresses, new_contracts)
                 SELECT d, b, t, f, g, fw::numeric, bw::numeric, na, nc
                 FROM UNNEST($1::bigint[], $2::bigint[], $3::bigint[], $4::bigint[], $5::bigint[], $6::text[], $7::text[],
                             $8::bigint[], $9::bigint[]) AS u(d, b, t, f, g, fw, bw, na, nc)
                 ON CONFLICT (day) DO UPDATE SET
                    blocks = x.blocks + excluded.blocks,
                    tx_count = x.tx_count + excluded.tx_count,
                    tx_failed = x.tx_failed + excluded.tx_failed,
                    gas_used = x.gas_used + excluded.gas_used,
                    fee_wei = x.fee_wei + excluded.fee_wei,
                    burned_wei = x.burned_wei + excluded.burned_wei,
                    new_addresses = x.new_addresses + excluded.new_addresses,
                    new_contracts = x.new_contracts + excluded.new_contracts",
                &[&ints.0, &ints.1, &ints.2, &ints.3, &ints.4, &wei.0, &wei.1, &ints.5, &ints.6],
            )?;
        }
        if with_pairs && !self.pairs.is_empty() {
            let mut cols: (Vec<i64>, Vec<i64>, Vec<i64>, Vec<String>, Vec<i64>, Vec<i64>) = Default::default();
            for ((f, t), p) in &self.pairs {
                cols.0.push(*f);
                cols.1.push(*t);
                cols.2.push(p.count);
                cols.3.push(p.wei.to_string());
                cols.4.push(p.first);
                cols.5.push(p.last);
            }
            c.execute(
                "INSERT INTO pairs AS x (from_id, to_id, tx_count, wei_total, first_block, last_block)
                 SELECT f, t, n, w::numeric, fb, lb
                 FROM UNNEST($1::bigint[], $2::bigint[], $3::bigint[], $4::text[], $5::bigint[], $6::bigint[])
                      AS u(f, t, n, w, fb, lb)
                 ON CONFLICT (from_id, to_id) DO UPDATE SET
                    tx_count = x.tx_count + excluded.tx_count,
                    wei_total = x.wei_total + excluded.wei_total,
                    first_block = LEAST(x.first_block, excluded.first_block),
                    last_block = GREATEST(x.last_block, excluded.last_block)",
                &[&cols.0, &cols.1, &cols.2, &cols.3, &cols.4, &cols.5],
            )?;
        }
        Ok(())
    }
}
