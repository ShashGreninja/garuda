//! The GraphQL service never talks to Geth. It learns which chain is current, and the node's
//! head / safe / finalized blocks, from what the indexer writes into each chain schema's `meta` table.

use std::sync::Arc;
use std::time::Duration;

use tracing::{info, warn};

use crate::db::{ChainDb, Conn};
use crate::state::{Heads, ReorgInfo, Shared};

/// What one look at the database found.
struct Seen {
    chain_id: u64,
    heads: Heads,
    reorg: Option<ReorgInfo>,
}

/// The current chain: of the `chain_<id>` schemas this login may read, the one whose heads the
/// indexer wrote most recently (during a reset two can exist for a moment).
fn look(c: &mut Conn) -> anyhow::Result<Option<Seen>> {
    let schemas: Vec<String> = c
        .query(
            "SELECT nspname::text FROM pg_namespace
             WHERE nspname LIKE 'chain\\_%' AND has_schema_privilege(nspname, 'USAGE')",
            &[],
        )?
        .iter()
        .map(|r| r.get(0))
        .collect();
    let mut best: Option<(i64, Seen)> = None;
    for s in schemas {
        let Some(chain_id) = s.strip_prefix("chain_").and_then(|x| x.parse::<u64>().ok()) else { continue };
        crate::db::check_ident(&s)?;
        let rows = match c.query(
            &format!(
                "SELECT k, v FROM {s}.meta
                 WHERE k IN ('node_head', 'safe_block', 'finalized_block', 'heads_at', 'last_reorg')"
            ),
            &[],
        ) {
            Ok(r) => r,
            Err(_) => continue, // schema being created or dropped right now
        };
        let get = |k: &str| rows.iter().find(|r| r.get::<_, String>(0) == k).map(|r| r.get::<_, String>(1));
        let num = |k: &str| get(k).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        let at = get("heads_at").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        let reorg = get("last_reorg").and_then(|v| serde_json::from_str::<serde_json::Value>(&v).ok()).and_then(|v| {
            Some(ReorgInfo { at: v["at"].as_i64()?, depth: v["depth"].as_u64()?, fork_block: v["fork_block"].as_u64()? })
        });
        let seen = Seen {
            chain_id,
            heads: Heads { head: num("node_head"), safe: num("safe_block"), finalized: num("finalized_block") },
            reorg,
        };
        if best.as_ref().is_none_or(|(t, _)| at > *t) {
            best = Some((at, seen));
        }
    }
    Ok(best.map(|(_, s)| s))
}

/// Keep `sh` pointed at the current chain and its heads; checks every `every`. Runs forever.
pub async fn follow(sh: Arc<Shared>, url: String, every: Duration) {
    let mut conn: Option<Conn> = None;
    loop {
        let url2 = url.clone();
        let prev = conn.take();
        let res = tokio::task::spawn_blocking(move || {
            let mut c = match prev {
                Some(c) if !c.is_closed() => c,
                _ => Conn::connect(&url2)?,
            };
            let seen = look(&mut c);
            Ok::<_, anyhow::Error>((c, seen))
        })
        .await;
        match res {
            Ok(Ok((c, Ok(seen)))) => {
                conn = Some(c);
                if let Some(s) = seen {
                    apply(&sh, &url, s);
                }
            }
            Ok(Ok((_, Err(e)))) | Ok(Err(e)) => warn!("graphql: reading chain state: {e:#}"),
            Err(e) => warn!("graphql: follower task: {e}"),
        }
        tokio::time::sleep(every).await;
    }
}

/// Run one look and apply it (tests use this to sync without waiting for the loop). Blocking.
pub fn follow_once(sh: &Shared, url: &str) -> anyhow::Result<bool> {
    let mut c = Conn::connect(url)?;
    let seen = look(&mut c)?;
    Ok(match seen {
        Some(s) => {
            apply(sh, url, s);
            true
        }
        None => false,
    })
}

fn apply(sh: &Shared, url: &str, s: Seen) {
    if sh.db().map(|d| d.chain_id) != Some(s.chain_id) {
        info!("graphql: following chain {}", s.chain_id);
        sh.set_db(Some(Arc::new(ChainDb::new(s.chain_id, url.to_string()))));
    }
    sh.set_heads(s.heads);
    if let Ok(mut g) = sh.last_reorg.lock() {
        *g = s.reorg;
    }
}
