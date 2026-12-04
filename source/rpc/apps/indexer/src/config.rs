#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheFinality {
    Safe,
    Finalized,
}

#[derive(Clone)]
pub struct Config {
    pub rpc_url: String,
    /// Postgres connection for the ingest writer (owns the per-chain schemas).
    pub database_url: String,
    /// Postgres connection for API reads; defaults to `database_url`.
    pub database_read_url: String,
    /// Read-only role the writer grants SELECT to on each chain schema (created if missing).
    pub db_reader_role: Option<String>,
    pub listen_addr: String,
    /// Blocks per JSON-RPC batch request.
    pub chunk_blocks: u64,
    /// Batch requests in flight during backfill.
    pub fetch_concurrency: usize,
    /// Head poll interval.
    pub poll_ms: u64,
    /// Stay this many blocks behind head (0 = index at head; reorgs are rolled back).
    pub confirmations: u64,
    /// First block to index on a fresh chain.
    pub start_block: u64,
    pub cache_max_bytes: u64,
    pub cache_finality: CacheFinality,
    /// Re-check chain id / genesis every N polls.
    pub reset_check_every: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            rpc_url: "http://127.0.0.1:8545".into(),
            database_url: "postgres://indexer@127.0.0.1:5432/indexer".into(),
            database_read_url: "postgres://indexer@127.0.0.1:5432/indexer".into(),
            db_reader_role: None,
            listen_addr: "0.0.0.0:3000".into(),
            chunk_blocks: 25,
            fetch_concurrency: 4,
            poll_ms: 2000,
            confirmations: 0,
            start_block: 0,
            cache_max_bytes: 64 << 20,
            cache_finality: CacheFinality::Finalized,
            reset_check_every: 15,
        }
    }
}

impl Config {
    pub fn from_env() -> Self {
        let d = Config::default();
        let s = |k: &str, v: String| std::env::var(k).unwrap_or(v);
        let n = |k: &str, v: u64| std::env::var(k).ok().and_then(|x| x.parse().ok()).unwrap_or(v);
        Config {
            rpc_url: s("RPC_URL", d.rpc_url),
            database_read_url: std::env::var("DATABASE_READ_URL")
                .ok()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| s("DATABASE_URL", d.database_url.clone())),
            database_url: s("DATABASE_URL", d.database_url),
            db_reader_role: std::env::var("DB_READER_ROLE").ok().filter(|v| !v.is_empty()),
            listen_addr: s("LISTEN_ADDR", d.listen_addr),
            chunk_blocks: n("CHUNK_BLOCKS", d.chunk_blocks).max(1),
            fetch_concurrency: n("FETCH_CONCURRENCY", d.fetch_concurrency as u64).max(1) as usize,
            poll_ms: n("POLL_MS", d.poll_ms),
            confirmations: n("CONFIRMATIONS", d.confirmations),
            start_block: n("START_BLOCK", d.start_block),
            cache_max_bytes: n("CACHE_MAX_BYTES", d.cache_max_bytes),
            cache_finality: match std::env::var("CACHE_FINALITY").as_deref() {
                Ok("safe") => CacheFinality::Safe,
                _ => CacheFinality::Finalized,
            },
            reset_check_every: n("RESET_CHECK_EVERY", d.reset_check_every).max(1),
        }
    }
}

/// `postgres://user:secret@host/db` → `postgres://user:***@host/db`, so logs never carry a password.
pub fn redact_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_string() };
    let Some((creds, host)) = rest.rsplit_once('@') else { return url.to_string() };
    match creds.split_once(':') {
        Some((user, _)) => format!("{scheme}://{user}:***@{host}"),
        None => url.to_string(),
    }
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("rpc_url", &self.rpc_url)
            .field("database_url", &redact_url(&self.database_url))
            .field("database_read_url", &redact_url(&self.database_read_url))
            .field("db_reader_role", &self.db_reader_role)
            .field("listen_addr", &self.listen_addr)
            .field("chunk_blocks", &self.chunk_blocks)
            .field("fetch_concurrency", &self.fetch_concurrency)
            .field("poll_ms", &self.poll_ms)
            .field("confirmations", &self.confirmations)
            .field("start_block", &self.start_block)
            .field("cache_max_bytes", &self.cache_max_bytes)
            .field("cache_finality", &self.cache_finality)
            .field("reset_check_every", &self.reset_check_every)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::redact_url;

    #[test]
    fn redacts_passwords() {
        assert_eq!(redact_url("postgres://u:pw@h:5432/d"), "postgres://u:***@h:5432/d");
        assert_eq!(redact_url("postgres://u@h/d"), "postgres://u@h/d");
        assert_eq!(redact_url("host=h user=u"), "host=h user=u");
    }
}
