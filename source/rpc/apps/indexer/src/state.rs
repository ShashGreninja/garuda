//! State shared between the ingest pipeline and the API.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crate::api::cache::GethCache;
use crate::config::{CacheFinality, Config};
use crate::db::ChainDb;

#[derive(Clone, Copy, Debug, Default)]
pub struct Heads {
    pub head: u64,
    pub safe: u64,
    pub finalized: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct ReorgInfo {
    pub at: i64,
    pub depth: u64,
    pub fork_block: u64,
}

pub struct Shared {
    pub cfg: Config,
    db: RwLock<Option<Arc<ChainDb>>>,
    head: AtomicU64,
    safe: AtomicU64,
    finalized: AtomicU64,
    pub last_reorg: Mutex<Option<ReorgInfo>>,
    pub cache: GethCache,
}

impl Shared {
    pub fn new(cfg: Config) -> Arc<Self> {
        let cache = GethCache::new(cfg.cache_max_bytes);
        Arc::new(Shared {
            cfg,
            db: RwLock::new(None),
            head: AtomicU64::new(0),
            safe: AtomicU64::new(0),
            finalized: AtomicU64::new(0),
            last_reorg: Mutex::new(None),
            cache,
        })
    }

    pub fn db(&self) -> Option<Arc<ChainDb>> {
        self.db.read().ok().and_then(|g| g.clone())
    }

    pub fn set_db(&self, db: Option<Arc<ChainDb>>) {
        if let Ok(mut g) = self.db.write() {
            *g = db;
        }
    }

    pub fn heads(&self) -> Heads {
        Heads {
            head: self.head.load(Ordering::Relaxed),
            safe: self.safe.load(Ordering::Relaxed),
            finalized: self.finalized.load(Ordering::Relaxed),
        }
    }

    pub fn set_heads(&self, h: Heads) {
        self.head.store(h.head, Ordering::Relaxed);
        self.safe.store(h.safe, Ordering::Relaxed);
        self.finalized.store(h.finalized, Ordering::Relaxed);
    }

    /// Highest block whose Geth replies may be cached (0 = nothing yet).
    pub fn cache_final_block(&self) -> u64 {
        match self.cfg.cache_finality {
            CacheFinality::Safe => self.safe.load(Ordering::Relaxed),
            CacheFinality::Finalized => self.finalized.load(Ordering::Relaxed),
        }
    }
}
