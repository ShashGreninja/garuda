//! Ingest pipeline: head tracking, reset guard, concurrent fetch, single writer, reorg guard.

pub mod fetch;
pub mod reorg;
pub mod tokens;
pub mod write;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Context};
use serde_json::{json, Value};
use tracing::{info, warn};

use crate::db::{chain_schemas, drop_schema, meta_get, meta_set, ChainDb};
use crate::rpc::Rpc;
use crate::state::{Heads, ReorgInfo, Shared};
use crate::util::{hex_str, hex_u64, now};
use fetch::{fetch_range, BlockData};
use write::Writer;

const MAX_REORG_DEPTH: u64 = 1024;

struct Chain {
    chain_id: u64,
    genesis: String,
    writer: Arc<Mutex<Writer>>,
    next: u64,
}

pub struct Indexer {
    sh: Arc<Shared>,
    rpc: Rpc,
    chain: Option<Chain>,
    polls: u64,
}

async fn blocking<T: Send + 'static>(
    w: &Arc<Mutex<Writer>>,
    f: impl FnOnce(&mut Writer) -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    let w = w.clone();
    tokio::task::spawn_blocking(move || {
        let mut g = w.lock().map_err(|_| anyhow!("writer lock poisoned"))?;
        f(&mut g)
    })
    .await?
}

impl Indexer {
    pub fn new(sh: Arc<Shared>, rpc: Rpc) -> Self {
        Indexer { sh, rpc, chain: None, polls: 0 }
    }

    pub async fn run(mut self) {
        loop {
            match self.tick().await {
                Ok(true) => {}
                Ok(false) => tokio::time::sleep(Duration::from_millis(self.sh.cfg.poll_ms)).await,
                Err(e) => {
                    warn!("ingest error: {e:#}");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    }

    /// Run ticks until caught up with the node (used by tests and at startup).
    pub async fn sync_to_head(&mut self) -> anyhow::Result<()> {
        while self.tick().await? {}
        // one idle tick: verifies the tip and loads pending token metadata
        while self.tick().await? {}
        Ok(())
    }

    /// One step. Returns true if more work is immediately available.
    pub async fn tick(&mut self) -> anyhow::Result<bool> {
        if self.chain.is_none() || self.polls.is_multiple_of(self.sh.cfg.reset_check_every) {
            self.ensure_chain().await?;
        }
        self.polls += 1;
        let heads = self.poll_heads().await?;
        let w = self.chain.as_ref().expect("chain set").writer.clone();
        blocking(&w, move |w| w.save_heads(heads)).await?;
        let cfg = self.sh.cfg.clone();
        let (next, writer) = {
            let c = self.chain.as_ref().expect("chain set");
            (c.next, c.writer.clone())
        };
        let target = heads.head.saturating_sub(cfg.confirmations);
        if next > target {
            // Node is behind our tip (it restarted, or reorged to a shorter chain): verify our tip.
            if next > 0 && next - 1 > target && heads.head > 0 {
                self.handle_reorg(target + 1).await?;
                return Ok(true);
            }
            self.fill_token_meta().await?;
            return Ok(false);
        }

        // Fetch up to `concurrency` chunks in parallel.
        let mut ranges = Vec::new();
        let mut s = next;
        while s <= target && ranges.len() < cfg.fetch_concurrency {
            let e = (s + cfg.chunk_blocks - 1).min(target);
            ranges.push((s, e));
            s = e + 1;
        }
        let rpc = &self.rpc;
        let parts = futures::future::try_join_all(ranges.iter().map(|&(s, e)| fetch_range(rpc, s, e))).await?;
        let blocks: Vec<BlockData> = parts.into_iter().flatten().collect();

        // Internal continuity: a reorg between chunk fetches would show up here.
        if let Some(i) = (1..blocks.len()).find(|&i| blocks[i].parent_hash != blocks[i - 1].hash) {
            warn!("fetched blocks not contiguous at {}; refetching", blocks[i].number);
            return Ok(true);
        }

        // Link to what we already have.
        let first = &blocks[0];
        if first.number > 0 {
            let n = first.number - 1;
            let stored = blocking(&writer, move |w| w.block_hash(n)).await?;
            if let Some(h) = stored {
                if h != first.parent_hash {
                    let at = first.number;
                    self.handle_reorg(at).await?;
                    return Ok(true);
                }
            }
        }

        let last = blocks.last().map(|b| b.number).unwrap_or(next);
        let count = blocks.len();
        let txs: usize = blocks.iter().map(|b| b.txs.len()).sum();
        blocking(&writer, move |w| w.write_batch(&blocks)).await?;
        if let Some(c) = self.chain.as_mut() {
            c.next = last + 1;
        }
        if count > 1 || txs > 0 {
            info!("indexed {}..={last} ({count} blocks, {txs} txs), head {}", last + 1 - count as u64, heads.head);
        }
        Ok(last < target)
    }

    async fn poll_heads(&self) -> anyhow::Result<Heads> {
        let res = self
            .rpc
            .batch_lenient(&[
                ("eth_blockNumber", json!([])),
                ("eth_getBlockByNumber", json!(["safe", false])),
                ("eth_getBlockByNumber", json!(["finalized", false])),
            ])
            .await?;
        let head = hex_u64(res[0].as_ref().map_err(|e| anyhow!("eth_blockNumber: {e}"))?)?;
        let num = |r: &Result<Value, String>| r.as_ref().ok().and_then(|b| hex_u64(&b["number"]).ok()).unwrap_or(0);
        let h = Heads { head, safe: num(&res[1]), finalized: num(&res[2]) };
        self.sh.set_heads(h);
        Ok(h)
    }

    /// Reset guard: a new chain id or genesis hash means a new Ephemery cycle.
    async fn ensure_chain(&mut self) -> anyhow::Result<()> {
        let chain_id = hex_u64(&self.rpc.call("eth_chainId", json!([])).await?)?;
        let genesis = self.rpc.call("eth_getBlockByNumber", json!(["0x0", false])).await?;
        let genesis = genesis["hash"].as_str().ok_or_else(|| anyhow!("genesis has no hash"))?.to_ascii_lowercase();
        if let Some(c) = &self.chain {
            if c.chain_id == chain_id && c.genesis == genesis {
                return Ok(());
            }
            warn!("network reset detected: chain {} -> {chain_id}", c.chain_id);
        }

        let url = self.sh.cfg.database_url.clone();
        let reader_role = self.sh.cfg.db_reader_role.clone();
        let start_block = self.sh.cfg.start_block;
        let g = genesis.clone();
        let (writer, next) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let role = reader_role.as_deref();
            let mut w = Writer::open(&url, chain_id, role)?;
            // Same chain id but a different genesis: a reset that reused the id. Start this schema over.
            if meta_get(&mut w.conn, "genesis_hash")?.is_some_and(|stored| stored != g) {
                drop_schema(&mut w.conn, chain_id)?;
                w = Writer::open(&url, chain_id, role)?;
            }
            meta_set(&mut w.conn, "chain_id", &chain_id.to_string())?;
            meta_set(&mut w.conn, "genesis_hash", &g)?;
            let next = w.last_block()?.map(|b| b + 1).unwrap_or(start_block);
            // Drop the schemas of earlier chains.
            for old in chain_schemas(&mut w.conn)? {
                if old != chain_id {
                    info!("dropping old chain schema chain_{old}");
                    drop_schema(&mut w.conn, old)?;
                }
            }
            Ok((w, next))
        })
        .await??;

        self.sh.cache.clear();
        self.sh.set_db(Some(Arc::new(ChainDb::new(chain_id, self.sh.cfg.database_read_url.clone()))));
        *self.sh.last_reorg.lock().unwrap() = None;
        info!("indexing chain {chain_id} (genesis {genesis}) from block {next}");
        self.chain = Some(Chain { chain_id, genesis, writer: Arc::new(Mutex::new(writer)), next });
        Ok(())
    }

    /// Our block `at - 1` doesn't match the node. Walk back to the common ancestor and roll back.
    async fn handle_reorg(&mut self, at: u64) -> anyhow::Result<()> {
        let chain = self.chain.as_mut().expect("chain set");
        let mut k = at.saturating_sub(1);
        let fork = loop {
            let ours = blocking(&chain.writer, move |w| w.block_hash(k)).await?;
            let Some(ours) = ours else { break k };
            let theirs = self.rpc.call("eth_getBlockByNumber", json!([format!("0x{k:x}"), false])).await?;
            let theirs = theirs["hash"].as_str().map(|s| s.to_ascii_lowercase());
            if theirs.as_deref() == Some(hex_str(&ours).as_str()) {
                break k;
            }
            if k == 0 || at - k > MAX_REORG_DEPTH {
                return Err(anyhow!("reorg deeper than {MAX_REORG_DEPTH} blocks at {at}"));
            }
            k -= 1;
        };
        let tip = chain.next.saturating_sub(1);
        let depth = tip.saturating_sub(fork);
        warn!("reorg: rolling back {depth} block(s) to fork block {fork}");
        blocking(&chain.writer, move |w| w.rollback(fork)).await.context("rollback")?;
        chain.next = fork + 1;
        self.sh.cache.invalidate_above(fork);
        let info = ReorgInfo { at: now(), depth, fork_block: fork };
        *self.sh.last_reorg.lock().unwrap() = Some(info);
        blocking(&chain.writer, move |w| w.save_reorg(info)).await?;
        Ok(())
    }

    async fn fill_token_meta(&mut self) -> anyhow::Result<()> {
        let chain = self.chain.as_ref().expect("chain set");
        let todo = blocking(&chain.writer, |w| tokens::pending(w, 50)).await?;
        if todo.is_empty() {
            return Ok(());
        }
        let metas = tokens::fetch(&self.rpc, &todo).await?;
        blocking(&chain.writer, move |w| tokens::store(w, &metas)).await
    }
}
