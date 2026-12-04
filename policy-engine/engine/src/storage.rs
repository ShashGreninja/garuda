//! f030201. Local transaction history in SQLite.
//!
//! Two connections, on purpose:
//!
//! - [`Writer`] is the only thing that may insert or update a row. `run` holds it from
//!   `reserve` (before broadcast) to `settle` (after the receipt), and the tag admin
//!   commands use it.
//! - [`Reader`] opens the file `SQLITE_OPEN_READ_ONLY` with `query_only=ON`. The `log`
//!   command cannot change a ledger row, and so cannot change a weekly cap.
//!
//! Config (payers, payees, the policy password hash) stays in `store.json`. This file is
//! created at `$XDG_STATE_HOME/policy-engine/policy-engine.db` by the first run.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

use alloy_primitives::{Address, U256};
use anyhow::{Context, Result, anyhow, bail};
use rusqlite::types::Value;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, TransactionBehavior, params, params_from_iter,
};
use serde::{Deserialize, Serialize};

use crate::input::fmt_units;
use crate::store::{LedgerEntry, Status};
use crate::types::{CapBreach, Receipt};

/// v2: `tx_hash` is no longer unique, so the payments of one batch transaction share it.
pub const SCHEMA_VERSION: i64 = 12;
/// The version `SCHEMA` itself creates; `V4` to `V12` are applied on top of it.
const V3: i64 = 3;
const V4_VERSION: i64 = 4;
const V5_VERSION: i64 = 5;
const V6_VERSION: i64 = 6;
const V7_VERSION: i64 = 7;
const V8_VERSION: i64 = 8;
const V9_VERSION: i64 = 9;
const V10_VERSION: i64 = 10;
const V11_VERSION: i64 = 11;
/// Longest `responses.message` and `node_errors.message` kept, in bytes (D103).
pub const MAX_LOGGED_MESSAGE: usize = 8 * 1024;
/// Longest `responses.data` kept, in bytes; a longer one is stored as NULL, `truncated` 1.
pub const MAX_LOGGED_DATA: usize = 64 * 1024;
pub const DEFAULT_TAG: &str = "uncategorized";
/// Bumped when the compiled-in Cedar policy changes meaning, so old rows can be explained.
/// `cedar-2`: payments carry an asset and USDC has its own caps (D187).
/// `cedar-3`: USDT has its own caps too (D188).
pub const POLICY_VERSION: &str = "cedar-3";

// Several daemon threads can open a fresh history at once. Serialize the version check and
// migrations within the daemon so they cannot both apply the same ALTER TABLE.
static MIGRATION_LOCK: Mutex<()> = Mutex::new(());

/// `$XDG_STATE_HOME/policy-engine/policy-engine.db`, falling back to `~/.local/state`.
pub fn default_path() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("HOME").ok_or_else(|| anyhow!("HOME is not set"))?)
            .join(".local")
            .join("state"),
    };
    Ok(base.join("policy-engine").join("policy-engine.db"))
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS transactions (
  tx_id                 TEXT PRIMARY KEY,
  run_id                TEXT NOT NULL,
  input_filename        TEXT,
  input_filetype        TEXT,

  chain_id              INTEGER NOT NULL,
  network_name          TEXT NOT NULL,
  tx_hash               TEXT,
  block_number          INTEGER,
  block_hash            TEXT,
  confirmations         INTEGER NOT NULL DEFAULT 0,
  status                TEXT NOT NULL CHECK (status IN
                          ('pending','sent','reverted','confirmed','abandoned','dropped')),
  nonce                 INTEGER,

  payer_wallet_name     TEXT NOT NULL,
  payer_address         TEXT NOT NULL,
  payee_address         TEXT NOT NULL,
  payee_name            TEXT,
  payee_name_source     TEXT CHECK (payee_name_source IN
                          ('saved_payee','invoice','user_typed','llm')),
  counterparty_type     TEXT CHECK (counterparty_type IN
                          ('person','organisation','contract','unknown')),
  memo                  TEXT,

  asset_type            TEXT NOT NULL CHECK (asset_type IN ('native','erc20')),
  token_address         TEXT,
  token_symbol          TEXT,
  token_decimals        INTEGER,
  amount_atomic         TEXT NOT NULL,
  amount_gwei           INTEGER,

  gas_limit             INTEGER,
  gas_used              INTEGER,
  gas_price_wei         TEXT,
  max_fee_per_gas_wei   TEXT,
  gas_cost_wei          TEXT,
  total_cost_wei        TEXT,

  occurred_at           INTEGER NOT NULL,
  created_at            INTEGER NOT NULL,

  overridden            INTEGER NOT NULL DEFAULT 0,
  breaches              TEXT,
  tx_cap_wei            TEXT,
  weekly_cap_wei        TEXT,
  week_total_before_wei TEXT,
  policy_version        TEXT,
  approval_decision     TEXT CHECK (approval_decision IN
                          ('confirmed','cancelled','auto')),
  approver              TEXT,

  plan_id               INTEGER,
  schedule_id           INTEGER,
  invoice_id            TEXT
) STRICT;

CREATE TABLE IF NOT EXISTS tags (
  tag_id       TEXT PRIMARY KEY,
  display_name TEXT NOT NULL,
  is_active    INTEGER NOT NULL DEFAULT 1,
  created_at   INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS transaction_tags (
  tx_id      TEXT NOT NULL REFERENCES transactions(tx_id),
  tag_id     TEXT NOT NULL REFERENCES tags(tag_id),
  is_primary INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (tx_id, tag_id)
) STRICT;

CREATE TABLE IF NOT EXISTS attachments (
  attachment_id TEXT PRIMARY KEY,
  tx_id         TEXT NOT NULL REFERENCES transactions(tx_id),
  filename      TEXT NOT NULL,
  filetype      TEXT NOT NULL,
  path          TEXT NOT NULL,
  sha256        TEXT NOT NULL,
  size          INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS ix_tx_time    ON transactions (occurred_at, status);
CREATE INDEX IF NOT EXISTS ix_tx_payee   ON transactions (payee_name, occurred_at);
CREATE INDEX IF NOT EXISTS ix_tx_pending ON transactions (created_at) WHERE status = 'pending';
CREATE INDEX IF NOT EXISTS ix_tag_lookup ON transaction_tags (tag_id, tx_id);
CREATE INDEX IF NOT EXISTS ix_tx_hash    ON transactions (tx_hash);

-- Every signed transaction the daemon broadcast, so a stuck one can be re-signed at its
-- nonce: `first_hash` is the hash the payments were recorded with, and speed-ups and
-- cancels of it share it (D83). Signed transactions are public once broadcast.
CREATE TABLE IF NOT EXISTS broadcasts (
  tx_hash    TEXT PRIMARY KEY,
  first_hash TEXT NOT NULL,
  kind       TEXT NOT NULL CHECK (kind IN ('original','speed_up','cancel')),
  raw        TEXT NOT NULL,
  created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS ix_broadcast_first ON broadcasts (first_hash, created_at);
"#;

/// v4: recurring payments (EIP-7702 mandates). Applied after `SCHEMA` on every path, so
/// `SCHEMA`'s `transactions` keeps the v1 column list that `migrate_v2` copies with `*`.
/// A collected cycle is a `transactions` row with `schedule_id` (the on-chain mandate id),
/// `cycle` (0-based) and `due_at`; the unique index makes logging a cycle twice a no-op.
const V4: &str = r#"
ALTER TABLE transactions ADD COLUMN cycle INTEGER;
ALTER TABLE transactions ADD COLUMN due_at INTEGER;
CREATE UNIQUE INDEX IF NOT EXISTS ux_cycle
  ON transactions (chain_id, payer_address, schedule_id, cycle) WHERE schedule_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS mandates (
  chain_id        INTEGER NOT NULL,
  payer_address   TEXT NOT NULL,
  mandate_id      INTEGER NOT NULL,
  payer_wallet_name TEXT NOT NULL,
  payee_address   TEXT NOT NULL,
  payee_name      TEXT,
  amount_atomic   TEXT NOT NULL,
  cap_atomic      TEXT NOT NULL,
  every_days      INTEGER NOT NULL,  -- 0 = monthly
  start_day       INTEGER NOT NULL,  -- UTC days since 1970-01-01
  count           INTEGER NOT NULL,
  status          TEXT NOT NULL CHECK (status IN ('active','paused','cancelled','revoked')),
  overridden      INTEGER NOT NULL DEFAULT 0,
  request_sha256  TEXT,
  approver        TEXT,
  created_at      INTEGER NOT NULL,
  created_tx_hash TEXT,
  PRIMARY KEY (chain_id, payer_address, mandate_id)
) STRICT;

-- Payer-signed lifecycle transactions, one row per mandate they touched.
CREATE TABLE IF NOT EXISTS mandate_events (
  chain_id      INTEGER NOT NULL,
  payer_address TEXT NOT NULL,
  mandate_id    INTEGER NOT NULL,
  kind          TEXT NOT NULL CHECK (kind IN ('created','paused','resumed','cancelled','revoked')),
  tx_hash       TEXT NOT NULL,
  gas_cost_wei  TEXT,
  approver      TEXT,
  at            INTEGER NOT NULL,
  UNIQUE (chain_id, payer_address, mandate_id, kind, tx_hash)
) STRICT;
"#;

/// v5 (daemon-recurring commit 2, D87): mandates paid from a RecurringPayer deposit by the
/// engine's executor. `contract_address` is NULL for an EIP-7702 mandate (the wallet holds
/// it). `mandate_events` is rebuilt for the new kinds and an amount; rows with
/// `mandate_id = 0` are about the contract, not one mandate (deposits, withdrawals, the
/// executor, executor runs).
const V5: &str = r#"
ALTER TABLE mandates ADD COLUMN contract_address TEXT;
CREATE TABLE mandate_events_v5 (
  chain_id      INTEGER NOT NULL,
  payer_address TEXT NOT NULL,
  mandate_id    INTEGER NOT NULL,
  kind          TEXT NOT NULL CHECK (kind IN ('created','paused','resumed','cancelled','revoked',
                  'run','unpaid','deposit','withdraw','executor')),
  tx_hash       TEXT NOT NULL,
  gas_cost_wei  TEXT,
  approver      TEXT,
  at            INTEGER NOT NULL,
  amount_wei    TEXT,
  UNIQUE (chain_id, payer_address, mandate_id, kind, tx_hash)
) STRICT;
INSERT INTO mandate_events_v5 (chain_id, payer_address, mandate_id, kind, tx_hash, gas_cost_wei, approver, at)
  SELECT chain_id, payer_address, mandate_id, kind, tx_hash, gas_cost_wei, approver, at FROM mandate_events;
DROP TABLE mandate_events;
ALTER TABLE mandate_events_v5 RENAME TO mandate_events;
"#;

/// v6 (D91): one row per request the daemon parsed (`requests`, reads included), its
/// metadata (`request_meta`, stored and never acted on), the tag each payee's payments
/// default to (`payee_tags`), and two more moments of a payment: the block's time and when
/// the engine settled it.
const V6: &str = r#"
ALTER TABLE transactions ADD COLUMN block_time INTEGER;
ALTER TABLE transactions ADD COLUMN settled_at INTEGER;
UPDATE transactions SET block_time = occurred_at WHERE schedule_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS requests (
  run_id         TEXT PRIMARY KEY,
  requested_at   INTEGER NOT NULL,
  received_at    INTEGER NOT NULL,
  decided_at     INTEGER,
  intent         TEXT NOT NULL,
  request_sha256 TEXT NOT NULL,
  approver       TEXT,
  code           TEXT
) STRICT;
CREATE INDEX IF NOT EXISTS ix_requests_time ON requests (received_at);

CREATE TABLE IF NOT EXISTS request_meta (
  run_id  TEXT NOT NULL REFERENCES requests(run_id),
  meta_id INTEGER NOT NULL,
  value   TEXT NOT NULL,
  PRIMARY KEY (run_id, meta_id)
) STRICT;

CREATE TABLE IF NOT EXISTS payee_tags (
  payee_address TEXT PRIMARY KEY,
  tag_id        TEXT NOT NULL REFERENCES tags(tag_id),
  linked_at     INTEGER NOT NULL
) STRICT;
"#;

/// v7: payment requests the user made (the `request` intent). Nothing here moves money.
/// ETH only: a token request adds its own columns when tokens are paid. `status` changes
/// only when the user marks it paid or cancels it; `settled_at` is when.
const V7: &str = r#"
CREATE TABLE IF NOT EXISTS payment_requests (
  request_id           INTEGER PRIMARY KEY AUTOINCREMENT,
  run_id               TEXT NOT NULL REFERENCES requests(run_id),
  chain_id             INTEGER NOT NULL,
  wallet_name          TEXT NOT NULL,
  to_address           TEXT NOT NULL,
  counterparty_name    TEXT,
  counterparty_address TEXT NOT NULL,
  amount_wei           TEXT NOT NULL,
  amount_gwei          INTEGER NOT NULL,
  uri                  TEXT NOT NULL,
  status               TEXT NOT NULL DEFAULT 'pending'
                         CHECK (status IN ('pending','paid','cancelled')),
  created_at           INTEGER NOT NULL,
  settled_at           INTEGER
) STRICT;
CREATE INDEX IF NOT EXISTS ix_payment_requests_open ON payment_requests (chain_id, status);
"#;

/// v8 (D103): what the chain and the engine answered. `receipts` keeps each receipt's JSON as
/// the node or cast printed it, by hash; `node_errors` what the node said when it refused a
/// broadcast (RPC URL scrubbed); `responses` every `done` the daemon sent for a `submit`,
/// `sequence` or (before D135) `admin` message (not the pipeline's `query` reads).
const V8: &str = r#"
CREATE TABLE IF NOT EXISTS receipts (
  tx_hash  TEXT PRIMARY KEY,
  chain_id INTEGER NOT NULL,
  raw      TEXT NOT NULL,
  saved_at INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS node_errors (
  error_id INTEGER PRIMARY KEY,
  chain_id INTEGER NOT NULL,
  tx_hash  TEXT,
  run_id   TEXT,
  stage    TEXT NOT NULL,
  message  TEXT NOT NULL,
  at       INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS ix_node_errors_hash ON node_errors (tx_hash);

CREATE TABLE IF NOT EXISTS responses (
  response_id INTEGER PRIMARY KEY,
  re          TEXT NOT NULL,
  kind        TEXT NOT NULL CHECK (kind IN ('submit','sequence','admin')),
  run_ids     TEXT NOT NULL,
  peer        TEXT,
  ok          INTEGER NOT NULL,
  code        TEXT NOT NULL,
  message     TEXT NOT NULL,
  data        TEXT,
  truncated   INTEGER NOT NULL DEFAULT 0,
  at          INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS ix_responses_time ON responses (at);
"#;

/// A broadcast the node refused, or a `cast publish` that failed (D103).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NodeError {
    pub at: i64,
    /// `at` as `YYYY-MM-DD HH:MM:SS`, UTC.
    pub at_utc: String,
    pub tx_hash: Option<String>,
    pub stage: String,
    pub message: String,
}

/// One `done` the daemon sent, as `query responses` lists it (D103).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResponseRow {
    pub at: i64,
    /// `at` as `YYYY-MM-DD HH:MM:SS`, UTC.
    pub at_utc: String,
    pub re: String,
    pub kind: String,
    pub run_ids: Vec<String>,
    pub peer: Option<String>,
    pub ok: bool,
    pub code: String,
    pub message: String,
    /// The `done.data` was over [`MAX_LOGGED_DATA`] and was not kept.
    pub truncated: bool,
}

/// A response to log: what `Conn::done` sent, who asked, and for which requests.
pub struct NewResponse<'a> {
    pub re: &'a str,
    pub kind: &'a str,
    pub run_ids: &'a [String],
    pub peer: Option<&'a str>,
    pub ok: bool,
    pub code: &'a str,
    pub message: &'a str,
    pub data: &'a serde_json::Value,
}

/// At most `max` bytes of `s`, cut on a character boundary.
fn bounded(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// v9 (BUG-01 of the second pentest): the days early a RecurringPayer may pay each mandate's
/// cycles (`Terms.alignDays`), so `reserved` counts every cycle one run can reach. A
/// batch_payer mandate logged before v9 has unknown terms and gets the contract's maximum
/// (31), which only errs toward refusing; an EIP-7702 mandate has no terms (0).
/// v9 also moves `derived` metadata (every id not in `query::USER_META`) out of
/// `request_meta` into `request_meta_derived`, which the SQL sandbox can't read (BUG-04). A
/// view or an authorizer rule on `request_meta` isn't enough: a CTE named like the view
/// reads the table under the view's name.
const V9: &str = r#"
ALTER TABLE mandates ADD COLUMN align_days INTEGER NOT NULL DEFAULT 0;
UPDATE mandates SET align_days = 31 WHERE contract_address IS NOT NULL;
CREATE TABLE IF NOT EXISTS request_meta_derived (
  run_id  TEXT NOT NULL REFERENCES requests(run_id),
  meta_id INTEGER NOT NULL,
  value   TEXT NOT NULL,
  PRIMARY KEY (run_id, meta_id)
) STRICT;
"#;

/// v11 (D188): the asset of a payment request, `NULL` for ETH, a token symbol (`USDT`)
/// otherwise; its `amount_wei` then holds the token's atomic units and its `amount_gwei` is 0,
/// so no ETH sum counts it. Payments already had
/// `asset_type`, `token_address`, `token_symbol` and `token_decimals`. It was v10 on the
/// `MVP-StableCoins_and_otherTokens` branch before MVP's `chain_transfers` took v10.
const V11: &str = r#"
ALTER TABLE payment_requests ADD COLUMN asset TEXT;
"#;

/// v12: every Cedar decision the engine made (D204), denials included, with the policy's
/// hash, so what checked a payment can be shown and audited later. Amounts and totals are
/// the asset's smallest unit as decimal text; `rules` is a JSON array of Cedar `@id`s.
const V12: &str = r#"
CREATE TABLE IF NOT EXISTS policy_decisions (
  id                INTEGER PRIMARY KEY AUTOINCREMENT,
  run_id            TEXT NOT NULL,
  decided_at        INTEGER NOT NULL,
  policy_sha256     TEXT NOT NULL,
  allowed           INTEGER NOT NULL,
  password_verified INTEGER NOT NULL,
  payer_address     TEXT NOT NULL,
  payee_address     TEXT NOT NULL,
  asset             TEXT NOT NULL,
  amount_atomic     TEXT NOT NULL,
  week_total        TEXT NOT NULL,
  wallet_week_total TEXT NOT NULL,
  rules             TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS policy_decisions_run ON policy_decisions(run_id, payee_address);
"#;

/// Moves the `derived` rows already in `request_meta` to `request_meta_derived`.
fn split_meta() -> String {
    let ids: Vec<String> = crate::query::USER_META.iter().map(u16::to_string).collect();
    let ids = ids.join(", ");
    format!(
        "INSERT INTO request_meta_derived SELECT * FROM request_meta WHERE meta_id NOT IN ({ids});
         DELETE FROM request_meta WHERE meta_id NOT IN ({ids});"
    )
}

/// v10: transfers into and out of the user's wallets as the chain indexer reported them
/// (D147), including ones the engine never sent. Nothing here counts toward a cap or is
/// settled: `transactions` stays the engine's own record. Addresses and hashes are lowercase
/// `0x` hex; `token_address` and `to_address` are '' for ETH and for a contract creation.
/// One row per wallet: a transfer between two of the user's wallets is stored for both.
const V10: &str = r#"
CREATE TABLE IF NOT EXISTS chain_transfers (
  chain_id             INTEGER NOT NULL,
  wallet_name          TEXT NOT NULL,
  wallet_address       TEXT NOT NULL,
  direction            TEXT NOT NULL CHECK (direction IN ('in','out','self')),
  tx_hash              TEXT NOT NULL,
  from_address         TEXT NOT NULL,
  to_address           TEXT NOT NULL DEFAULT '',
  counterparty_address TEXT NOT NULL DEFAULT '',
  counterparty_name    TEXT,
  asset                TEXT NOT NULL,
  token_address        TEXT NOT NULL DEFAULT '',
  token_decimals       INTEGER,
  amount_atomic        TEXT NOT NULL,
  amount_gwei          INTEGER,
  block_number         INTEGER,
  block_time           INTEGER,
  failed               INTEGER NOT NULL DEFAULT 0,
  source               TEXT NOT NULL DEFAULT 'indexer',
  fetched_at           INTEGER NOT NULL,
  UNIQUE (chain_id, wallet_address, tx_hash, token_address, from_address, to_address, amount_atomic)
) STRICT;
CREATE INDEX IF NOT EXISTS ix_chain_wallet ON chain_transfers (chain_id, wallet_address, block_number);
CREATE INDEX IF NOT EXISTS ix_chain_time   ON chain_transfers (chain_id, block_time);
CREATE INDEX IF NOT EXISTS ix_chain_hash   ON chain_transfers (tx_hash);
CREATE INDEX IF NOT EXISTS ix_tx_hash_lower ON transactions (lower(tx_hash));
"#;

/// Every transfer of the user's addresses once (D147): the engine's own payments, and the
/// chain's transfers the engine didn't send (received, or sent from another app with the
/// same address). A transfer between two of the user's wallets is its sending side only: the
/// receiving wallet's chain `in` row is left out when the sender's row (the engine's, or the
/// chain's `out`) has the same hash, so it is neither counted twice nor read as money
/// received. `history direction=in` still lists it (D150).
/// A chain row without a block time has `at` NULL, so no time range counts it (D150). An
/// engine row that never got past `pending` (or was marked `dropped` or `abandoned`) while the
/// chain has the payment gives way to the chain row, so a payment the engine lost track of
/// still counts once. What "how much did I spend" and "how many transactions" read. Created again
/// on open whenever the stored definition differs, so an older database gets this one.
const ALL_TRANSFERS: &str = r#"CREATE VIEW all_transfers AS
SELECT 'engine' AS source, t.chain_id AS chain_id, t.payer_wallet_name AS wallet_name,
       lower(t.payer_address) AS wallet_address, 'out' AS direction,
       lower(t.tx_hash) AS tx_hash, lower(t.payee_address) AS counterparty_address,
       t.payee_name AS counterparty_name,
       coalesce(t.payee_name, lower(t.payee_address)) AS counterparty,
       CASE WHEN t.asset_type = 'native' THEN 'ETH' ELSE t.token_symbol END AS asset,
       t.amount_atomic AS amount_atomic, t.amount_gwei AS amount_gwei,
       t.occurred_at AS at, t.status AS status,
       (SELECT g.tag_id FROM transaction_tags g WHERE g.tx_id = t.tx_id
         ORDER BY g.is_primary DESC, g.tag_id LIMIT 1) AS tag
  FROM transactions t
 WHERE t.status IN ('sent','confirmed','reverted')
    OR NOT EXISTS (SELECT 1 FROM chain_transfers c2 WHERE c2.tx_hash = lower(t.tx_hash)
                     AND c2.direction <> 'in' AND c2.wallet_address = lower(t.payer_address))
UNION ALL
SELECT 'chain', c.chain_id, c.wallet_name, c.wallet_address, c.direction, c.tx_hash,
       c.counterparty_address, c.counterparty_name,
       coalesce(c.counterparty_name, nullif(c.counterparty_address, ''), 'a new contract'),
       c.asset, c.amount_atomic, c.amount_gwei,
       c.block_time,
       CASE WHEN c.failed THEN 'reverted' ELSE 'confirmed' END,
       NULL
  FROM chain_transfers c
 WHERE NOT EXISTS (SELECT 1 FROM transactions t2 WHERE lower(t2.tx_hash) = c.tx_hash
                     AND c.direction <> 'in' AND lower(t2.payer_address) = c.wallet_address
                     AND t2.status IN ('sent','confirmed','reverted'))
   AND NOT (c.direction = 'in'
            AND (EXISTS (SELECT 1 FROM chain_transfers c3 WHERE c3.tx_hash = c.tx_hash
                           AND c3.chain_id = c.chain_id AND c3.wallet_address = c.from_address)
                 OR EXISTS (SELECT 1 FROM transactions t3 WHERE lower(t3.tx_hash) = c.tx_hash
                              AND lower(t3.payer_address) = c.from_address)));
"#;

/// An earlier sync stored each ETH transfer twice: once from the transaction and once from
/// its EIP-7708 `Transfer` log (emitted by `0xff…fe`), as an unknown token. The log row
/// becomes ETH where it is the only copy (a transfer made inside a contract call) and is
/// dropped where the ETH row exists. Part of the v10 migration, so it runs once: only a
/// history that synced before the merge (pre-merge v8) can hold such rows. The same history
/// may hold a token that calls itself ETH stored with asset 'ETH': it becomes 'token'.
const NATIVE_REPAIR: &str = r#"
UPDATE OR IGNORE chain_transfers
   SET token_address = '', asset = 'ETH', token_decimals = NULL,
       amount_gwei = CASE
         WHEN length(amount_atomic) <= 9 THEN 0
         WHEN length(amount_atomic) <= 27
           THEN CAST(substr(amount_atomic, 1, length(amount_atomic) - 9) AS INTEGER)
       END
 WHERE token_address = '0xfffffffffffffffffffffffffffffffffffffffe';
DELETE FROM chain_transfers WHERE token_address = '0xfffffffffffffffffffffffffffffffffffffffe';
UPDATE chain_transfers SET asset = 'token' WHERE token_address <> '' AND upper(asset) = 'ETH';
"#;

/// How a transfer `from` → `to` touches `wallet`: `out`, `in`, `self`, or None when the
/// wallet is on neither side (it took part some other way, such as a contract it called).
pub fn direction_of(wallet: Address, from: Address, to: Option<Address>) -> Option<&'static str> {
    match (from == wallet, to == Some(wallet)) {
        (true, true) => Some("self"),
        (true, false) => Some("out"),
        (false, true) => Some("in"),
        (false, false) => None,
    }
}

/// The other side of a transfer seen from a wallet: the sender of what it received, else the
/// receiver (None for a contract creation).
pub fn counterparty_of(direction: &str, from: Address, to: Option<Address>) -> Option<Address> {
    if direction == "in" { Some(from) } else { to }
}

/// One transfer to store in `chain_transfers`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainTransfer {
    pub wallet_name: String,
    pub wallet_address: Address,
    pub direction: &'static str,
    pub tx_hash: String,
    pub from: Address,
    pub to: Option<Address>,
    /// The other side's saved name (a payee or one of the user's wallets) when stored.
    pub counterparty_name: Option<String>,
    /// `None`: ETH.
    pub token: Option<Address>,
    pub asset: String,
    pub token_decimals: Option<u8>,
    pub amount: U256,
    pub block: Option<u64>,
    pub time: Option<u64>,
    pub failed: bool,
}

/// A stored chain transfer, with whether the engine's own history has its hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChainRow {
    pub chain_id: u64,
    pub wallet_name: String,
    pub wallet_address: String,
    pub direction: String,
    pub tx_hash: String,
    pub from_address: String,
    pub to_address: String,
    pub counterparty_address: String,
    pub asset: String,
    pub token_address: String,
    pub token_decimals: Option<i64>,
    pub amount_atomic: String,
    pub block_number: Option<i64>,
    pub block_time: Option<i64>,
    /// `block_time`, else `fetched_at`, as `YYYY-MM-DD HH:MM:SS` UTC (SQLite's `datetime`).
    pub time_utc: String,
    pub failed: bool,
    pub fetched_at: i64,
    pub in_history: bool,
}

/// What `chain_transfers` returns: one chain, some wallets (empty = all), a direction
/// (`in`, `out` or None), one counterparty, a time range, failed or not, only rows the
/// history lacks.
#[derive(Debug, Clone, Default)]
pub struct ChainFilter {
    pub chain_id: u64,
    pub wallets: Vec<Address>,
    pub direction: Option<String>,
    pub counterparty: Option<Address>,
    /// A time range leaves out rows without a block time: when they happened isn't known.
    pub since: Option<i64>,
    pub until: Option<i64>,
    /// `Some(true)`: only failed transfers (history's `reverted`); `Some(false)`: only the
    /// ones that went through (`confirmed`).
    pub failed: Option<bool>,
    pub unsynced: bool,
    pub limit: u32,
}

/// Whether the engine's own history has chain row `c`: a payment with its hash sent from
/// the same wallet, that got as far as `sent` (as `all_transfers` reads it: an engine row
/// stuck at `pending`, `dropped` or `abandoned` gives way to the chain's). The receiving side
/// of a payment between the user's own wallets is not (D150). `lower(t.tx_hash)` matches
/// `ix_tx_hash_lower`.
const IN_HISTORY: &str = "EXISTS (SELECT 1 FROM transactions t WHERE lower(t.tx_hash) = c.tx_hash
           AND c.direction <> 'in' AND lower(t.payer_address) = c.wallet_address
           AND t.status IN ('sent','confirmed','reverted'))";

fn hex(a: Address) -> String {
    format!("{a:#x}")
}

/// `FROM chain_transfers c WHERE ...` for `f`, and its arguments.
fn chain_where(f: &ChainFilter) -> (String, Vec<Value>) {
    let mut sql = String::from(" FROM chain_transfers c WHERE c.chain_id = ?");
    let mut args = vec![Value::Integer(f.chain_id as i64)];
    if !f.wallets.is_empty() {
        sql.push_str(&format!(
            " AND c.wallet_address IN ({})",
            vec!["?"; f.wallets.len()].join(",")
        ));
        args.extend(f.wallets.iter().map(|w| Value::Text(hex(*w))));
    }
    match f.direction.as_deref() {
        Some("in") => sql.push_str(" AND c.direction = 'in'"),
        Some("out") => sql.push_str(" AND c.direction = 'out'"),
        _ => {}
    }
    if let Some(c) = f.counterparty {
        sql.push_str(" AND c.counterparty_address = ?");
        args.push(Value::Text(hex(c)));
    }
    if let Some(s) = f.since {
        sql.push_str(" AND c.block_time >= ?");
        args.push(Value::Integer(s));
    }
    if let Some(u) = f.until {
        sql.push_str(" AND c.block_time < ?");
        args.push(Value::Integer(u));
    }
    if let Some(failed) = f.failed {
        sql.push_str(" AND c.failed = ?");
        args.push(Value::Integer(i64::from(failed)));
    }
    if f.unsynced {
        sql.push_str(&format!(" AND NOT {IN_HISTORY}"));
    }
    (sql, args)
}

/// How many stored chain transfers match `f` (its `limit` is ignored).
fn chain_count(conn: &Connection, f: &ChainFilter) -> Result<u64> {
    let (from, args) = chain_where(f);
    let n: i64 = conn.query_row(
        &format!("SELECT count(*){from}"),
        params_from_iter(args),
        |r| r.get(0),
    )?;
    Ok(n as u64)
}

fn chain_rows(conn: &Connection, f: &ChainFilter) -> Result<Vec<ChainRow>> {
    let (from, mut args) = chain_where(f);
    let mut sql = format!(
        "SELECT c.*, {IN_HISTORY} AS in_history,
                datetime(coalesce(c.block_time, c.fetched_at), 'unixepoch') AS time_utc{from}"
    );
    sql.push_str(
        " ORDER BY COALESCE(c.block_number, 0) DESC, COALESCE(c.block_time, c.fetched_at) DESC,
                   c.tx_hash LIMIT ?",
    );
    args.push(Value::Integer(i64::from(if f.limit == 0 {
        50
    } else {
        f.limit
    })));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(args), |r| {
        Ok(ChainRow {
            chain_id: r.get::<_, i64>("chain_id")? as u64,
            wallet_name: clean(r.get("wallet_name")?),
            wallet_address: clean(r.get("wallet_address")?),
            direction: clean(r.get("direction")?),
            tx_hash: clean(r.get("tx_hash")?),
            from_address: clean(r.get("from_address")?),
            to_address: clean(r.get("to_address")?),
            counterparty_address: clean(r.get("counterparty_address")?),
            asset: clean(r.get("asset")?),
            token_address: clean(r.get("token_address")?),
            token_decimals: r.get("token_decimals")?,
            amount_atomic: clean(r.get("amount_atomic")?),
            block_number: r.get("block_number")?,
            block_time: r.get("block_time")?,
            time_utc: r.get("time_utc")?,
            failed: r.get::<_, i64>("failed")? != 0,
            fetched_at: r.get("fetched_at")?,
            in_history: r.get::<_, i64>("in_history")? != 0,
        })
    })?;
    rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
}

/// A mandate as the engine logs it. Addresses are lowercase `0x` hex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MandateRow {
    pub chain_id: u64,
    pub payer_address: String,
    pub mandate_id: u64,
    pub payer_wallet_name: String,
    pub payee_address: String,
    pub payee_name: Option<String>,
    pub amount_atomic: String,
    pub cap_atomic: String,
    /// Days between cycles; 0 = monthly.
    pub every_days: u32,
    pub start_day: i64,
    pub count: u32,
    pub status: String,
    pub overridden: bool,
    pub request_sha256: Option<String>,
    pub approver: Option<String>,
    pub created_at: i64,
    pub created_tx_hash: Option<String>,
    /// The RecurringPayer holding it; `None` for an EIP-7702 mandate (the wallet holds it).
    pub contract_address: Option<String>,
    /// Days early a run may pay a cycle (the RecurringPayer's `Terms.alignDays`); 0 for 7702.
    pub align_days: u32,
}

impl MandateRow {
    /// UTC day cycle `n` (0-based) falls due, by the same maths as the contract.
    pub fn due_day(&self, n: u32) -> i64 {
        use crate::batch::mandate::{Every, Mandate};
        Mandate {
            id: String::new(),
            payee: crate::types::PayeeRef::Address(Address::ZERO),
            amount_wei: U256::ZERO,
            start: self.start_day,
            every: match self.every_days {
                0 => Every::Monthly,
                d if d & crate::batch::abi::MONTHS_FLAG != 0 => {
                    Every::Months(d & !crate::batch::abi::MONTHS_FLAG)
                }
                d => Every::Days(d),
            },
            cycles: self.count,
            cap_wei: None,
        }
        .due(n)
    }
}

/// One cycle a payee collected (a `CyclePaid` log).
pub struct Cycle<'a> {
    pub mandate: &'a MandateRow,
    pub network_name: &'a str,
    pub cycle: u32,
    /// UTC day the cycle fell due.
    pub due_day: i64,
    pub amount_wei: U256,
    pub tx_hash: &'a str,
    pub block_number: u64,
    pub block_hash: Option<&'a str>,
    pub block_time: u64,
}

/// A parsed request as the daemon received it. Its metadata is written by
/// [`Writer::finish_request`], and only for a request that ran (BUG-03).
pub struct NewRequest<'a> {
    pub run_id: &'a str,
    pub requested_at: u64,
    pub intent: &'a str,
    pub sha256: &'a str,
    pub approver: Option<&'a str>,
}

pub struct NewPaymentRequest<'a> {
    pub run_id: &'a str,
    pub chain_id: u64,
    pub wallet_name: &'a str,
    pub to_address: Address,
    pub counterparty_name: Option<&'a str>,
    pub counterparty_address: Address,
    /// Wei, or `asset`'s atomic units.
    pub amount_wei: U256,
    /// A token symbol (`USDT`), `None` for ETH (D188).
    pub asset: Option<&'a str>,
    pub uri: &'a str,
}

/// A payment request as the history keeps it. Addresses are lowercase `0x` hex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentRequestRow {
    pub id: i64,
    pub wallet_name: String,
    pub to_address: String,
    pub counterparty_name: Option<String>,
    pub counterparty_address: String,
    /// Wei, or `asset`'s atomic units.
    pub amount_wei: String,
    /// A token symbol (`USDT`), `None` for ETH.
    pub asset: Option<String>,
    pub uri: String,
    pub status: String,
    pub created_at: i64,
    pub settled_at: Option<i64>,
}

/// What `run` hands to [`Writer::reserve`]. Money and chain facts only; nothing from the
/// LLM reaches this struct except through the resolved `ResolvedTx` already checked by the
/// engine.
pub struct NewTx<'a> {
    pub run_id: &'a str,
    pub input_filename: Option<&'a str>,
    pub input_filetype: Option<&'a str>,
    pub chain_id: u64,
    pub network_name: &'a str,
    pub payer_wallet_name: &'a str,
    pub payer_address: Address,
    pub payee_address: Address,
    pub payee_name: Option<&'a str>,
    pub payee_name_source: Option<&'a str>,
    pub counterparty_type: Option<&'a str>,
    pub memo: Option<&'a str>,
    pub amount_wei: U256,
    pub amount_gwei: Option<i64>,
    pub occurred_at: u64,
    pub overridden: bool,
    pub breaches: &'a [CapBreach],
    pub tx_cap_wei: Option<U256>,
    pub weekly_cap_wei: Option<U256>,
    pub week_total_before_wei: U256,
    pub policy_version: &'a str,
    pub approver: Option<&'a str>,
    pub tags: &'a [String],
    /// A token payment's `(symbol, contract, decimals)` (D187); `None` for ETH. The row is
    /// then `erc20`, `amount_atomic` is in the token's smallest unit, and `amount_gwei` is
    /// left NULL so no ETH sum ever counts it.
    pub token: Option<(&'a str, Address, u8)>,
}

/// A row as printed by `log`. `amount_display` is filled after the query so the SQL stays
/// free of float maths.
/// A Cedar decision to record (D204). Addresses are lowercase `0x` hex.
#[derive(Debug, Clone, PartialEq)]
pub struct NewDecision {
    pub decided_at: u64,
    pub policy_sha256: String,
    pub allowed: bool,
    pub password_verified: bool,
    pub payer_address: String,
    pub payee_address: String,
    pub asset: String,
    pub amount_atomic: String,
    pub week_total: String,
    pub wallet_week_total: String,
    pub rules: Vec<String>,
}

/// A recorded decision, as `query tx` shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DecisionRow {
    pub decided_at: i64,
    pub policy_sha256: String,
    pub allowed: bool,
    pub password_verified: bool,
    pub rules: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TxRow {
    pub tx_id: String,
    pub occurred_at: i64,
    pub occurred_utc: String,
    pub created_at: i64,
    pub status: String,
    pub chain_id: i64,
    pub network_name: String,
    pub payer_wallet_name: String,
    pub payer_address: String,
    pub payee_name: Option<String>,
    pub payee_address: String,
    pub tags: Vec<String>,
    pub amount_atomic: String,
    pub amount_display: String,
    pub asset_type: String,
    pub token_symbol: Option<String>,
    pub token_decimals: Option<i64>,
    pub tx_hash: Option<String>,
    pub block_number: Option<i64>,
    pub gas_used: Option<i64>,
    pub gas_cost_wei: Option<String>,
    pub total_cost_wei: Option<String>,
    pub overridden: bool,
    pub memo: Option<String>,
    /// For a collected recurring cycle: the mandate (payee name or address, then `#id`)…
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mandate: Option<String>,
    /// …and which cycle of how many, 1-based, e.g. `3/12`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycle: Option<String>,
    /// The payment in a sentence (`log::summary`).
    pub summary: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentRow {
    pub attachment_id: String,
    pub filename: String,
    pub filetype: String,
    pub path: String,
    pub sha256: String,
    pub size: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagRow {
    pub tag_id: String,
    pub display_name: String,
    pub is_active: bool,
    pub tx_count: i64,
}

#[derive(Debug, Clone)]
pub struct PendingTx {
    pub tx_id: String,
    pub tx_hash: String,
    pub run_id: String,
    pub payer_address: String,
    pub payee_address: String,
    pub payee_name: Option<String>,
    /// Wei, or `token_symbol`'s atomic units.
    pub amount_wei: String,
    /// The token paid (D188), `None` for ETH.
    pub token_symbol: Option<String>,
}

/// A broadcast transaction: `(tx_hash, kind, signed raw)`.
pub type Broadcast = (String, String, String);

/// Filters for `log`. `limit` of 0 means 20.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub status: Option<String>,
    pub payee: Option<String>,
    pub tags: Vec<String>,
    pub tx_hash: Option<String>,
    pub limit: u32,
}

pub struct Reader {
    conn: Connection,
}

pub struct Writer {
    conn: Connection,
    path: PathBuf,
}

fn next_id(prefix: &str) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{nanos:032x}-{seq:04x}")
}

pub fn run_id() -> String {
    next_id("run")
}

fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
    }
    Ok(())
}

/// SQLite creates the `-wal` and `-shm` siblings itself, and with the process umask (often
/// 0644) rather than the database's 0600. A database in a shared directory would then leak
/// recent rows through the WAL. Chmod all three after every write.
fn lock_down(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let mut targets = vec![path.to_path_buf()];
    for suffix in ["-wal", "-shm"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        targets.push(PathBuf::from(name));
    }
    for target in targets {
        match fs::set_permissions(&target, fs::Permissions::from_mode(0o600)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("chmod 600 {}", target.display())),
        }
    }
    Ok(())
}

fn has_table(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![name],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2",
            params![table, column],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn open_connection(path: &Path, flags: OpenFlags) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, flags)
        .with_context(|| format!("opening {}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(5))?;
    Ok(conn)
}

fn schema_version(conn: &Connection) -> Result<i64> {
    Ok(conn.pragma_query_value(None, "user_version", |r| r.get(0))?)
}

fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)
        .context("creating the transaction history schema")?;
    conn.pragma_update(None, "user_version", V3)?;
    conn.execute(
        "INSERT OR IGNORE INTO tags (tag_id, display_name, is_active, created_at)
         VALUES (?1, ?1, 1, ?2)",
        params![DEFAULT_TAG, crate::store::now() as i64],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO meta (key, value) VALUES ('engine_version', ?1)",
        params![env!("CARGO_PKG_VERSION")],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO meta (key, value) VALUES ('created_at', ?1)",
        params![crate::store::now().to_string()],
    )?;
    Ok(())
}

/// v1 → v2: drops `UNIQUE` from `tx_hash` by rebuilding the table (SQLite can't drop a
/// constraint), keeping every row. Foreign keys are off for the swap, as SQLite documents.
fn migrate_v2(conn: &Connection) -> Result<()> {
    let start = SCHEMA
        .find("CREATE TABLE IF NOT EXISTS transactions (")
        .ok_or_else(|| anyhow!("no transactions table in the schema"))?;
    let end = start + SCHEMA[start..].find(") STRICT;").unwrap_or(0) + ") STRICT;".len();
    let table = SCHEMA[start..end].replace(
        "CREATE TABLE IF NOT EXISTS transactions (",
        "CREATE TABLE transactions_v2 (",
    );
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let done = conn.execute_batch(&format!(
        "BEGIN IMMEDIATE;
         {table}
         INSERT INTO transactions_v2 SELECT * FROM transactions;
         DROP TABLE transactions;
         ALTER TABLE transactions_v2 RENAME TO transactions;
         {SCHEMA}
         PRAGMA user_version = {V3};
         COMMIT;"
    ));
    if done.is_err() {
        let _ = conn.execute_batch("ROLLBACK;");
    }
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    done.context("migrating the history to schema v2")
}

impl Writer {
    /// Creates the directory and the database on first use, then runs the schema migration.
    pub fn open(path: &Path) -> Result<Writer> {
        let _migration = MIGRATION_LOCK
            .lock()
            .map_err(|_| anyhow!("history migration lock poisoned"))?;
        ensure_parent(path)?;
        // Create the file with 0600 ourselves: SQLite would honour the umask (usually 022).
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("creating {}", path.display()))?;
        #[cfg(unix)]
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("chmod 600 {}", path.display()))?;

        let conn = open_connection(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             PRAGMA foreign_keys = ON;",
        )?;
        let v = schema_version(&conn)?;
        match v {
            0 => migrate(&conn)?,
            1 => migrate_v2(&conn)?,
            // v3 only adds the `broadcasts` table.
            2 => conn
                .execute_batch(&format!(
                    "BEGIN IMMEDIATE; {SCHEMA} PRAGMA user_version = {V3}; COMMIT;"
                ))
                .context("migrating the history to schema v3")?,
            V3 | V4_VERSION | V5_VERSION | V6_VERSION | V7_VERSION | V8_VERSION | V9_VERSION
            | V10_VERSION | V11_VERSION => {}
            v if v == SCHEMA_VERSION => {}
            v if v > SCHEMA_VERSION => bail!(
                "{} is schema v{v}, but this binary only understands v{SCHEMA_VERSION}; upgrade policy-engine",
                path.display()
            ),
            v => bail!(
                "{} is schema v{v}, but this binary expects v{SCHEMA_VERSION}; run a newer policy-engine once to migrate",
                path.display()
            ),
        }
        if v < V4_VERSION {
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; {V4} PRAGMA user_version = {V4_VERSION}; COMMIT;"
            ))
            .context("migrating the history to schema v4")?;
        }
        if v < V5_VERSION {
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; {V5} PRAGMA user_version = {V5_VERSION}; COMMIT;"
            ))
            .context("migrating the history to schema v5")?;
        }
        if v < V6_VERSION {
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; {V6} PRAGMA user_version = {V6_VERSION}; COMMIT;"
            ))
            .context("migrating the history to schema v6")?;
        }
        if v < V7_VERSION {
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; {V7} PRAGMA user_version = {V7_VERSION}; COMMIT;"
            ))
            .context("migrating the history to schema v7")?;
        }
        // A history from `policy-engine-daemon-inbound` before it merged its base is v8 with
        // `chain_transfers` (now v10) and without the base's v8 tables. V8 only creates tables
        // and indexes IF NOT EXISTS, so running it again on such a history is safe.
        if v < V8_VERSION || (v == V8_VERSION && !has_table(&conn, "receipts")?) {
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; {V8} PRAGMA user_version = {V8_VERSION}; COMMIT;"
            ))
            .context("migrating the history to schema v8")?;
        }
        if v < V9_VERSION {
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; {V9} {} PRAGMA user_version = {V9_VERSION}; COMMIT;",
                split_meta()
            ))
            .context("migrating the history to schema v9")?;
        }
        // A history from `MVP-StableCoins_and_otherTokens` before it merged MVP is v10 with
        // `payment_requests.asset` and without `chain_transfers`. V10 only creates tables and
        // indexes IF NOT EXISTS, and NATIVE_REPAIR has nothing to repair in a new table.
        if v < V10_VERSION || (v == V10_VERSION && !has_table(&conn, "chain_transfers")?) {
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; {V10} {NATIVE_REPAIR} PRAGMA user_version = {V10_VERSION}; COMMIT;"
            ))
            .context("migrating the history to schema v10")?;
        }
        if v < V11_VERSION {
            let add = if has_column(&conn, "payment_requests", "asset")? {
                ""
            } else {
                V11
            };
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; {add} PRAGMA user_version = {V11_VERSION}; COMMIT;"
            ))
            .context("migrating the history to schema v11")?;
        }
        if v < SCHEMA_VERSION {
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; {V12} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
            ))
            .context("migrating the history to schema v12")?;
        }
        let view: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'view' AND name = 'all_transfers'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if view.as_deref() != Some(ALL_TRANSFERS.trim().trim_end_matches(';')) {
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; DROP VIEW IF EXISTS all_transfers; {ALL_TRANSFERS} COMMIT;"
            ))
            .context("creating the all_transfers view")?;
        }
        lock_down(path)?;
        Ok(Writer {
            conn,
            path: path.to_path_buf(),
        })
    }

    /// Stores `rows` for `wallet` in one transaction. With `range` `(from, to)`, the stored
    /// rows from block `from` on (through `to`, when the fetch stopped before the head) are
    /// replaced first: a reorg that dropped or moved a transfer there leaves nothing stale
    /// behind. Without it, `rows` are only added: the fetch didn't cover a known range.
    pub fn replace_chain_transfers(
        &mut self,
        chain_id: u64,
        wallet: Address,
        range: Option<(u64, Option<u64>)>,
        rows: &[ChainTransfer],
    ) -> Result<usize> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some((from, to)) = range {
            tx.execute(
                "DELETE FROM chain_transfers WHERE chain_id = ?1 AND wallet_address = ?2
                   AND block_number >= ?3 AND (?4 IS NULL OR block_number <= ?4)",
                params![
                    chain_id as i64,
                    hex(wallet),
                    from as i64,
                    to.map(|t| t as i64)
                ],
            )?;
        }
        let now = crate::store::now() as i64;
        let mut n = 0;
        {
            let mut ins = tx.prepare(
                "INSERT OR REPLACE INTO chain_transfers (chain_id, wallet_name, wallet_address,
                   direction, tx_hash, from_address, to_address, counterparty_address, asset,
                   token_address, token_decimals, amount_atomic, amount_gwei, block_number,
                   block_time, failed, fetched_at, counterparty_name)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
            )?;
            for r in rows {
                let other = counterparty_of(r.direction, r.from, r.to);
                let gwei = (r.token.is_none())
                    .then(|| i64::try_from(r.amount / U256::from(1_000_000_000u64)).ok())
                    .flatten();
                n += ins.execute(params![
                    chain_id as i64,
                    r.wallet_name,
                    hex(r.wallet_address),
                    r.direction,
                    r.tx_hash.to_ascii_lowercase(),
                    hex(r.from),
                    r.to.map(hex).unwrap_or_default(),
                    other.map(hex).unwrap_or_default(),
                    r.asset,
                    r.token.map(hex).unwrap_or_default(),
                    r.token_decimals.map(i64::from),
                    r.amount.to_string(),
                    gwei,
                    r.block.map(|b| b as i64),
                    r.time.map(|t| t as i64),
                    r.failed as i64,
                    now,
                    r.counterparty_name,
                ])?;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    /// Sets every stored chain transfer's `counterparty_name` from `names` (the first name
    /// for an address wins), and clears it where the address has none any more, so a payee
    /// saved, renamed or removed after the transfer was synced reads right in `all_transfers`.
    /// Only rows that differ are written.
    pub fn name_chain_counterparties(&mut self, names: &[(Address, String)]) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        let names: Vec<(String, &str)> = (names.iter())
            .filter(|(a, _)| seen.insert(*a))
            .map(|(a, n)| (hex(*a), n.as_str()))
            .collect();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (a, n) in &names {
            tx.execute(
                "UPDATE chain_transfers SET counterparty_name = ?1
                  WHERE counterparty_address = ?2 AND counterparty_name IS NOT ?1",
                params![n, a],
            )?;
        }
        let known = vec!["?"; names.len()].join(",");
        tx.execute(
            &format!(
                "UPDATE chain_transfers SET counterparty_name = NULL
                  WHERE counterparty_name IS NOT NULL AND counterparty_address NOT IN ({known})"
            ),
            rusqlite::params_from_iter(names.iter().map(|(a, _)| a)),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn chain_transfers(&self, f: &ChainFilter) -> Result<Vec<ChainRow>> {
        chain_rows(&self.conn, f)
    }

    /// Records a pending row before broadcast. Returns the internal tx id.
    pub fn reserve(&mut self, tx: &NewTx<'_>) -> Result<String> {
        let id = next_id("tx");
        let amount = tx.amount_wei.to_string();
        let breaches = serde_json::to_string(tx.breaches)?;
        let tx_cap = tx.tx_cap_wei.map(|v| v.to_string());
        let weekly_cap = tx.weekly_cap_wei.map(|v| v.to_string());
        let week_before = tx.week_total_before_wei.to_string();
        let payer = format!("{:#x}", tx.payer_address);
        let payee = format!("{:#x}", tx.payee_address);
        let now = crate::store::now() as i64;
        let overridden = if tx.overridden { 1 } else { 0 };

        let dbtx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        for tag in tx.tags {
            let exists = dbtx
                .query_row(
                    "SELECT 1 FROM tags WHERE tag_id = ?1 AND is_active = 1",
                    params![tag],
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
            if !exists {
                bail!("unknown tag {tag:?}: add it first (`add tag {tag}` in the wallet)");
            }
        }

        dbtx.execute(
            "INSERT INTO transactions (
               tx_id, run_id, input_filename, input_filetype,
               chain_id, network_name, confirmations, status,
               payer_wallet_name, payer_address, payee_address, payee_name,
               payee_name_source, counterparty_type, memo,
               asset_type, amount_atomic, amount_gwei,
               occurred_at, created_at, overridden, breaches,
               tx_cap_wei, weekly_cap_wei, week_total_before_wei,
               policy_version, approval_decision, approver,
               token_address, token_symbol, token_decimals
             ) VALUES (
               ?1, ?2, ?3, ?4,
               ?5, ?6, 0, 'pending',
               ?7, ?8, ?9, ?10,
               ?11, ?12, ?13,
               ?25, ?14, ?15,
               ?16, ?17, ?18, ?19,
               ?20, ?21, ?22,
               ?23, 'confirmed', ?24,
               ?26, ?27, ?28
             )",
            params![
                id,
                tx.run_id,
                tx.input_filename,
                tx.input_filetype,
                tx.chain_id as i64,
                tx.network_name,
                tx.payer_wallet_name,
                payer,
                payee,
                tx.payee_name,
                tx.payee_name_source,
                tx.counterparty_type,
                tx.memo,
                amount,
                tx.amount_gwei,
                tx.occurred_at as i64,
                now,
                overridden,
                breaches,
                tx_cap,
                weekly_cap,
                week_before,
                tx.policy_version,
                tx.approver,
                if tx.token.is_some() {
                    "erc20"
                } else {
                    "native"
                },
                tx.token.map(|t| format!("{:#x}", t.1)),
                tx.token.map(|t| t.0),
                tx.token.map(|t| i64::from(t.2)),
            ],
        )?;

        for (i, tag) in tx.tags.iter().enumerate() {
            dbtx.execute(
                "INSERT INTO transaction_tags (tx_id, tag_id, is_primary) VALUES (?1, ?2, ?3)",
                params![id, tag, if i == 0 { 1 } else { 0 }],
            )?;
        }

        dbtx.commit()?;
        lock_down(&self.path)?;
        Ok(id)
    }

    /// Marks a reserved row sent or reverted, with the receipt's block and gas figures.
    pub fn settle(
        &mut self,
        tx_id: &str,
        receipt: &Receipt,
        gas_limit: Option<u64>,
        max_fee_wei: Option<U256>,
    ) -> Result<()> {
        let status = if receipt.success { "sent" } else { "reverted" };
        self.settle_as(tx_id, receipt, (gas_limit, max_fee_wei), status)
    }

    /// Settles a row whose payment never went out because a cancel was mined at its nonce
    /// (D83): `dropped`, with the cancel's hash and its gas as the only cost.
    pub fn settle_cancelled(
        &mut self,
        tx_id: &str,
        receipt: &Receipt,
        gas_limit: Option<u64>,
        max_fee_wei: Option<U256>,
    ) -> Result<()> {
        let r = Receipt {
            success: false,
            ..receipt.clone()
        };
        self.settle_as(tx_id, &r, (gas_limit, max_fee_wei), "dropped")
    }

    fn settle_as(
        &mut self,
        tx_id: &str,
        receipt: &Receipt,
        (gas_limit, max_fee_wei): (Option<u64>, Option<U256>),
        status: &str,
    ) -> Result<()> {
        let (amount, asset): (String, String) = self.conn.query_row(
            "SELECT amount_atomic, asset_type FROM transactions WHERE tx_id = ?1",
            params![tx_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let amount = U256::from_str_radix(&amount, 10)?;

        let gas_price = receipt.gas_price_wei.or(max_fee_wei);
        let gas_cost = gas_price.map(|p| U256::from(receipt.gas_used).saturating_mul(p));
        // A reverted transfer moved no value, so its only cost is gas; so is a token
        // payment's ETH cost (`total_cost_wei` is in wei, D188).
        let total = gas_cost.map(|c| {
            if receipt.success && asset == "native" {
                amount.saturating_add(c)
            } else {
                c
            }
        });

        let changed = self.conn.execute(
            "UPDATE transactions SET
               status = ?2,
               tx_hash = ?3,
               block_number = ?4,
               confirmations = 1,
               gas_limit = COALESCE(?5, gas_limit),
               gas_used = ?6,
               gas_price_wei = COALESCE(?7, gas_price_wei),
               max_fee_per_gas_wei = COALESCE(?8, max_fee_per_gas_wei),
               gas_cost_wei = ?9,
               total_cost_wei = ?10,
               settled_at = ?11
             WHERE tx_id = ?1 AND status = 'pending'",
            params![
                tx_id,
                status,
                receipt.tx_hash,
                receipt.block as i64,
                gas_limit.map(|v| v as i64),
                receipt.gas_used as i64,
                gas_price.map(|v| v.to_string()),
                max_fee_wei.map(|v| v.to_string()),
                gas_cost.map(|v| v.to_string()),
                total.map(|v| v.to_string()),
                crate::store::now() as i64,
            ],
        )?;
        if changed == 0 {
            bail!("history row {tx_id} is no longer pending; refusing to overwrite it");
        }
        lock_down(&self.path)?;
        match self.conn.query_row(
            "SELECT chain_id FROM transactions WHERE tx_id = ?1",
            params![tx_id],
            |r| r.get::<_, i64>(0),
        ) {
            Ok(chain_id) => self.save_receipt(chain_id as u64, receipt),
            Err(e) => eprintln!("could not save the receipt of {tx_id}: {e}"),
        }
        Ok(())
    }

    /// Keeps the receipt's JSON by hash, when it has one (D103). Saving it again (the
    /// payments of one batch share a receipt) replaces it with the same text. It is a log: a
    /// failure is printed and never fails the payment, deploy or run that produced it.
    pub fn save_receipt(&mut self, chain_id: u64, receipt: &Receipt) {
        let Some(raw) = &receipt.raw else {
            return;
        };
        let saved = self.conn.execute(
            "INSERT OR REPLACE INTO receipts (tx_hash, chain_id, raw, saved_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                receipt.tx_hash,
                chain_id as i64,
                raw,
                crate::store::now() as i64
            ],
        );
        if let Err(e) = saved
            .map_err(anyhow::Error::from)
            .and_then(|_| lock_down(&self.path))
        {
            eprintln!("could not save the receipt of {}: {e:#}", receipt.tx_hash);
        }
    }

    /// Records what the node said when a broadcast failed (D103). `message` is already
    /// scrubbed of the RPC URL's secrets (`cast::scrub`).
    pub fn node_error(
        &mut self,
        chain_id: u64,
        tx_hash: Option<&str>,
        run_id: Option<&str>,
        stage: &str,
        message: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO node_errors (chain_id, tx_hash, run_id, stage, message, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                chain_id as i64,
                tx_hash,
                run_id,
                stage,
                bounded(message, MAX_LOGGED_MESSAGE),
                crate::store::now() as i64
            ],
        )?;
        lock_down(&self.path)
    }

    /// Records one `done` the daemon sent (D103). `data` over [`MAX_LOGGED_DATA`] is left out
    /// and marked `truncated`.
    pub fn add_response(&mut self, r: &NewResponse<'_>) -> Result<()> {
        let data = (!r.data.is_null()).then(|| r.data.to_string());
        let truncated = data.as_ref().is_some_and(|d| d.len() > MAX_LOGGED_DATA);
        self.conn.execute(
            "INSERT INTO responses (re, kind, run_ids, peer, ok, code, message, data, truncated, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                r.re,
                r.kind,
                serde_json::to_string(r.run_ids)?,
                r.peer,
                r.ok,
                r.code,
                bounded(r.message, MAX_LOGGED_MESSAGE),
                if truncated { None } else { data },
                truncated,
                crate::store::now() as i64
            ],
        )?;
        lock_down(&self.path)
    }

    /// Every Cedar decision of a run (D204), in the order they were made.
    pub fn add_decisions(&mut self, run_id: &str, rows: &[NewDecision]) -> Result<()> {
        for d in rows {
            self.conn.execute(
                "INSERT INTO policy_decisions (run_id, decided_at, policy_sha256, allowed, password_verified,
                   payer_address, payee_address, asset, amount_atomic, week_total, wallet_week_total, rules)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    run_id,
                    d.decided_at as i64,
                    d.policy_sha256,
                    d.allowed,
                    d.password_verified,
                    d.payer_address,
                    d.payee_address,
                    d.asset,
                    d.amount_atomic,
                    d.week_total,
                    d.wallet_week_total,
                    serde_json::to_string(&d.rules)?,
                ],
            )?;
        }
        lock_down(&self.path)
    }

    /// Removes the hash from a pending row whose transaction the node refused: the hash was
    /// recorded before broadcast (D83) and never existed on chain.
    pub fn forget_hash(&mut self, tx_id: &str, tx_hash: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE transactions SET tx_hash = NULL
             WHERE tx_id = ?1 AND status = 'pending' AND tx_hash = ?2",
            params![tx_id, tx_hash],
        )?;
        lock_down(&self.path)
    }

    /// Forgets a broadcast the node refused (saved before it was sent, D83).
    pub fn drop_broadcast(&mut self, tx_hash: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM broadcasts WHERE tx_hash = ?1",
            params![tx_hash],
        )?;
        lock_down(&self.path)
    }

    /// Marks a reserved row abandoned: it was never broadcast, so it stops counting.
    pub fn abandon(&mut self, tx_id: &str) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE transactions SET status = 'abandoned', settled_at = ?2
             WHERE tx_id = ?1 AND status = 'pending'",
            params![tx_id, crate::store::now() as i64],
        )?;
        if changed == 0 {
            bail!("history row {tx_id} is no longer pending; refusing to overwrite it");
        }
        lock_down(&self.path)
    }

    /// Pending rows with a hash on `chain_id`, older than `older_than_secs`, for `reconcile`.
    pub fn pending(&self, chain_id: u64, older_than_secs: u64) -> Result<Vec<PendingTx>> {
        let cutoff = crate::store::now().saturating_sub(older_than_secs) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT tx_id, tx_hash, run_id, payer_address, payee_address, payee_name, amount_atomic,
                    token_symbol
             FROM transactions
             WHERE status = 'pending' AND tx_hash IS NOT NULL
               AND chain_id = ?1 AND created_at < ?2
             ORDER BY created_at",
        )?;
        let rows = stmt.query_map(params![chain_id as i64, cutoff], |r| {
            Ok(PendingTx {
                tx_id: r.get(0)?,
                tx_hash: r.get(1)?,
                run_id: r.get(2)?,
                payer_address: r.get(3)?,
                payee_address: r.get(4)?,
                payee_name: r.get(5)?,
                amount_wei: r.get(6)?,
                token_symbol: clean_opt(r.get(7)?),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn tag_exists(&self, tag: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM tags WHERE tag_id = ?1 AND is_active = 1",
                params![tag],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Adds a tag (or reactivates one). The id is the normalised name used by `--tag`.
    pub fn add_tag(&mut self, name: &str) -> Result<String> {
        let tag = crate::input::name(name).with_context(|| format!("tag {name:?}"))?;
        self.conn.execute(
            "INSERT INTO tags (tag_id, display_name, is_active, created_at)
             VALUES (?1, ?2, 1, ?3)
             ON CONFLICT(tag_id) DO UPDATE SET is_active = 1",
            params![tag, name.trim(), crate::store::now() as i64],
        )?;
        lock_down(&self.path)?;
        Ok(tag)
    }

    /// Hides a tag without deleting history. Past transactions keep it.
    pub fn set_tag_active(&mut self, name: &str, active: bool) -> Result<String> {
        let tag = crate::input::name(name).with_context(|| format!("tag {name:?}"))?;
        if !active && tag == DEFAULT_TAG {
            bail!("`{DEFAULT_TAG}` cannot be hidden: it is the default for payments without a tag");
        }
        let changed = self.conn.execute(
            "UPDATE tags SET is_active = ?2 WHERE tag_id = ?1",
            params![tag, if active { 1 } else { 0 }],
        )?;
        if changed == 0 {
            bail!("no tag called {tag:?}");
        }
        lock_down(&self.path)?;
        Ok(tag)
    }

    /// The time of block `block` on `chain_id`, for every row it settled.
    pub fn set_block_time(&mut self, chain_id: u64, block: u64, time: u64) -> Result<()> {
        self.conn.execute(
            "UPDATE transactions SET block_time = ?3
             WHERE chain_id = ?1 AND block_number = ?2 AND block_time IS NULL",
            params![chain_id as i64, block as i64, time as i64],
        )?;
        lock_down(&self.path)
    }

    /// The active tag payments to `payee` default to, if the user linked one.
    pub fn linked_tag(&self, payee: Address) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT l.tag_id FROM payee_tags l JOIN tags t ON t.tag_id = l.tag_id
                 WHERE l.payee_address = ?1 AND t.is_active = 1",
                params![format!("{payee:#x}")],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Links `payee` to `tag` (which must exist), or unlinks it with `None`.
    pub fn link_tag(&mut self, payee: Address, tag: Option<&str>) -> Result<()> {
        let addr = format!("{payee:#x}");
        match tag {
            Some(t) => {
                if !self.tag_exists(t)? {
                    bail!("there is no tag \"{t}\"");
                }
                self.conn.execute(
                    "INSERT INTO payee_tags (payee_address, tag_id, linked_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(payee_address) DO UPDATE SET tag_id = ?2, linked_at = ?3",
                    params![addr, t, crate::store::now() as i64],
                )?
            }
            None => self.conn.execute(
                "DELETE FROM payee_tags WHERE payee_address = ?1",
                params![addr],
            )?,
        };
        lock_down(&self.path)
    }

    /// Records a parsed request and its metadata as it arrives.
    pub fn add_request(&mut self, r: &NewRequest<'_>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO requests (run_id, requested_at, received_at, intent, request_sha256, approver)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                r.run_id,
                r.requested_at as i64,
                crate::store::now() as i64,
                r.intent,
                r.sha256,
                r.approver
            ],
        )?;
        lock_down(&self.path)
    }

    /// How a request ended, when the user last answered one of its prompts, and its
    /// metadata. The daemon passes metadata only for a request that ended `ok`: one the
    /// engine refused keeps just its row, so refusals can't fill the disk (BUG-03).
    pub fn finish_request(
        &mut self,
        run_id: &str,
        code: &str,
        decided_at: Option<u64>,
        meta: &[(u16, String)],
    ) -> Result<()> {
        let dbtx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        dbtx.execute(
            "UPDATE requests SET code = ?2, decided_at = ?3 WHERE run_id = ?1",
            params![run_id, code, decided_at.map(|t| t as i64)],
        )?;
        for (id, value) in meta {
            // `derived` ids go where the SQL sandbox can't read them (BUG-04).
            let sql = if crate::query::USER_META.contains(id) {
                "INSERT INTO request_meta (run_id, meta_id, value) VALUES (?1, ?2, ?3)"
            } else {
                "INSERT INTO request_meta_derived (run_id, meta_id, value) VALUES (?1, ?2, ?3)"
            };
            dbtx.execute(sql, params![run_id, *id as i64, value])?;
        }
        dbtx.commit()?;
        lock_down(&self.path)
    }

    /// Records a payment request the user approved; returns its id.
    pub fn add_payment_request(&mut self, r: &NewPaymentRequest<'_>) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO payment_requests
               (run_id, chain_id, wallet_name, to_address, counterparty_name,
                counterparty_address, amount_wei, amount_gwei, uri, created_at, asset)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                r.run_id,
                r.chain_id as i64,
                r.wallet_name,
                format!("{:#x}", r.to_address),
                r.counterparty_name,
                format!("{:#x}", r.counterparty_address),
                r.amount_wei.to_string(),
                // gwei is an ETH unit: a token request stores 0 there (the column is NOT NULL).
                if r.asset.is_none() {
                    crate::caps::amount_gwei(r.amount_wei)?
                } else {
                    0
                },
                r.uri,
                crate::store::now() as i64,
                r.asset
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        lock_down(&self.path)?;
        Ok(id)
    }

    /// The payment requests on `chain_id`, newest first; only those in `status` when given.
    pub fn payment_requests(
        &self,
        chain_id: u64,
        status: Option<&str>,
    ) -> Result<Vec<PaymentRequestRow>> {
        payment_requests(&self.conn, chain_id, status)
    }

    /// Marks a pending request `paid` or `cancelled`. False when there is no such pending
    /// request on `chain_id`.
    pub fn settle_payment_request(&mut self, chain_id: u64, id: i64, status: &str) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE payment_requests SET status = ?3, settled_at = ?4
             WHERE chain_id = ?1 AND request_id = ?2 AND status = 'pending'",
            params![chain_id as i64, id, status, crate::store::now() as i64],
        )?;
        lock_down(&self.path)?;
        Ok(n == 1)
    }

    /// One-time import of `store.json`'s old write-ahead ledger, so the weekly cap survives
    /// the move to SQLite. Does nothing once the history has any row.
    pub fn import_legacy(&mut self, entries: &[LedgerEntry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM transactions", [], |r| r.get(0))?;
        if count > 0 {
            return Ok(());
        }

        let dbtx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for e in entries {
            let tx_id = format!("legacy-{}", e.id);
            let status = match e.status {
                Status::Pending => "pending",
                Status::Sent => "sent",
                Status::Reverted => "reverted",
            };
            let amount = e.wei.to_string();
            let gwei = crate::caps::amount_gwei(e.wei).ok();
            dbtx.execute(
                "INSERT OR IGNORE INTO transactions (
                   tx_id, run_id, chain_id, network_name, status, tx_hash,
                   payer_wallet_name, payer_address, payee_address,
                   asset_type, amount_atomic, amount_gwei,
                   occurred_at, created_at, overridden
                 ) VALUES (
                   ?1, 'legacy', ?2, 'legacy', ?3, ?4,
                   'legacy', '', ?5,
                   'native', ?6, ?7,
                   ?8, ?9, ?10
                 )",
                params![
                    tx_id,
                    e.chain_id as i64,
                    status,
                    e.tx_hash,
                    format!("{:#x}", e.payee),
                    amount,
                    gwei,
                    e.timestamp as i64,
                    e.timestamp as i64,
                    if e.overridden { 1 } else { 0 },
                ],
            )?;
            dbtx.execute(
                "INSERT OR IGNORE INTO transaction_tags (tx_id, tag_id, is_primary)
                 VALUES (?1, ?2, 1)",
                params![tx_id, DEFAULT_TAG],
            )?;
        }
        dbtx.commit()?;
        lock_down(&self.path)?;
        Ok(())
    }

    /// Puts the hash on a pending row whose send failed after broadcast, so `reconcile` can
    /// check it later. Never touches a settled row or overwrites a hash (D67).
    /// Records a file stored with a payment (the daemon keeps the bytes at `path`).
    pub fn add_attachment(
        &mut self,
        tx_id: &str,
        filename: &str,
        filetype: &str,
        path: &Path,
        sha256: &str,
        size: usize,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO attachments (attachment_id, tx_id, filename, filetype, path, sha256, size)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                next_id("att"),
                tx_id,
                filename,
                filetype,
                path.to_string_lossy(),
                sha256,
                size as i64
            ],
        )?;
        lock_down(&self.path)
    }

    /// The nonce a payment's transaction was signed with, so `clear pending` can tell a
    /// payment that can still be mined from one whose nonce went to another transaction.
    pub fn record_nonce(&mut self, tx_id: &str, nonce: u64) -> Result<()> {
        self.conn.execute(
            "UPDATE transactions SET nonce = ?2 WHERE tx_id = ?1",
            params![tx_id, nonce as i64],
        )?;
        lock_down(&self.path)
    }

    /// The payer and nonce recorded for a row, if any.
    pub fn nonce_of(&self, tx_id: &str) -> Result<Option<(String, u64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT payer_address, nonce FROM transactions WHERE tx_id = ?1 AND nonce IS NOT NULL",
                params![tx_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)),
            )
            .optional()?)
    }

    /// Saves a signed transaction that was broadcast. `kind` is `original`, `speed_up` or
    /// `cancel`; an original is its own `first_hash`.
    pub fn add_broadcast(
        &mut self,
        first_hash: &str,
        tx_hash: &str,
        kind: &str,
        raw: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO broadcasts (tx_hash, first_hash, kind, raw, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![tx_hash, first_hash, kind, raw, crate::store::now() as i64],
        )?;
        lock_down(&self.path)
    }

    /// The first hash of `hash` (itself for an original) and every broadcast sharing it,
    /// oldest first, as `(tx_hash, kind, raw)`.
    pub fn broadcasts(&self, hash: &str) -> Result<Option<(String, Vec<Broadcast>)>> {
        let Some(first) = self
            .conn
            .query_row(
                "SELECT first_hash FROM broadcasts WHERE tx_hash = ?1",
                params![hash],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        else {
            return Ok(None);
        };
        let mut stmt = self.conn.prepare(
            "SELECT tx_hash, kind, raw FROM broadcasts WHERE first_hash = ?1 ORDER BY created_at, rowid",
        )?;
        let all = stmt
            .query_map(params![first], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Some((first, all)))
    }

    /// Logs a mandate the payer approved (or found on chain by the scan). A mandate already
    /// logged keeps its row.
    pub fn add_mandate(&mut self, m: &MandateRow) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO mandates (
               chain_id, payer_address, mandate_id, payer_wallet_name, payee_address, payee_name,
               amount_atomic, cap_atomic, every_days, start_day, count, status, overridden,
               request_sha256, approver, created_at, created_tx_hash, contract_address, align_days
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
            params![
                m.chain_id as i64,
                m.payer_address,
                m.mandate_id as i64,
                m.payer_wallet_name,
                m.payee_address,
                m.payee_name,
                m.amount_atomic,
                m.cap_atomic,
                m.every_days,
                m.start_day,
                m.count,
                m.status,
                m.overridden as i64,
                m.request_sha256,
                m.approver,
                m.created_at,
                m.created_tx_hash,
                m.contract_address,
                m.align_days,
            ],
        )?;
        lock_down(&self.path)
    }

    /// Records something a RecurringPayer did that moves no mandate's status: an executor
    /// `run` (its gas), a cycle it couldn't pay (`unpaid`), a `deposit`, a `withdraw` or a new
    /// `executor`. `mandate_id` is 0 unless it is about one mandate. Returns whether it was new.
    #[allow(clippy::too_many_arguments)]
    pub fn payer_event(
        &mut self,
        (chain_id, payer): (u64, &str),
        mandate_id: u64,
        kind: &str,
        tx_hash: &str,
        gas_cost_wei: Option<U256>,
        amount_wei: Option<U256>,
        at: u64,
    ) -> Result<bool> {
        if !matches!(kind, "run" | "unpaid" | "deposit" | "withdraw" | "executor") {
            bail!("unknown payer event {kind:?}");
        }
        let new = self.conn.execute(
            "INSERT OR IGNORE INTO mandate_events
               (chain_id, payer_address, mandate_id, kind, tx_hash, gas_cost_wei, amount_wei, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                chain_id as i64,
                payer,
                mandate_id as i64,
                kind,
                tx_hash,
                gas_cost_wei.map(|g| g.to_string()),
                amount_wei.map(|a| a.to_string()),
                at as i64
            ],
        )? == 1;
        lock_down(&self.path)?;
        Ok(new)
    }

    /// Records a lifecycle event (`created`, `paused`, `resumed`, `cancelled` or `revoked`)
    /// and moves the mandate to the matching status. Recording the same event twice (the
    /// request, then the scan) changes nothing. Returns whether it was new.
    #[allow(clippy::too_many_arguments)]
    pub fn mandate_event(
        &mut self,
        (chain_id, payer): (u64, &str),
        mandate_id: u64,
        kind: &str,
        tx_hash: &str,
        gas_cost_wei: Option<U256>,
        approver: Option<&str>,
        at: u64,
    ) -> Result<bool> {
        let status = match kind {
            "created" | "resumed" => "active",
            "paused" => "paused",
            "cancelled" => "cancelled",
            "revoked" => "revoked",
            other => bail!("unknown mandate event {other:?}"),
        };
        let dbtx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let new = dbtx.execute(
            "INSERT OR IGNORE INTO mandate_events
               (chain_id, payer_address, mandate_id, kind, tx_hash, gas_cost_wei, approver, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                chain_id as i64,
                payer,
                mandate_id as i64,
                kind,
                tx_hash,
                gas_cost_wei.map(|g| g.to_string()),
                approver,
                at as i64
            ],
        )? == 1;
        // A cancelled mandate can only be revoked after, and a revoked one never changes.
        if new {
            dbtx.execute(
                "UPDATE mandates SET status = ?4
                 WHERE chain_id = ?1 AND payer_address = ?2 AND mandate_id = ?3
                   AND status != 'revoked' AND (status != 'cancelled' OR ?4 = 'revoked')",
                params![chain_id as i64, payer, mandate_id as i64, status],
            )?;
        }
        dbtx.commit()?;
        lock_down(&self.path)?;
        Ok(new)
    }

    /// Logs a collected cycle as a `sent` row, approved `auto` by the mandate. The payee paid
    /// the gas, so there is none, and no nonce: the row is never pending. Returns the row's
    /// id, the same every time for the same cycle (a second call changes nothing).
    pub fn record_cycle(&mut self, c: &Cycle<'_>) -> Result<String> {
        let m = c.mandate;
        let id = format!(
            "cycle-{}-{}-{}-{}",
            m.chain_id, m.payer_address, m.mandate_id, c.cycle
        );
        let amount = c.amount_wei.to_string();
        self.conn.execute(
            "INSERT OR IGNORE INTO transactions (
               tx_id, run_id, chain_id, network_name, tx_hash, block_number, block_hash,
               confirmations, status, payer_wallet_name, payer_address, payee_address,
               payee_name, payee_name_source, asset_type, amount_atomic, total_cost_wei,
               occurred_at, created_at, overridden, policy_version, approval_decision,
               approver, schedule_id, cycle, due_at, block_time, settled_at
             ) VALUES (
               ?1, ?2, ?3, ?4, ?2, ?5, ?6,
               1, 'sent', ?7, ?8, ?9,
               ?10, ?11, 'native', ?12, ?12,
               ?13, ?14, ?15, ?16, 'auto',
               ?17, ?18, ?19, ?20, ?13, ?14
             )",
            params![
                id,
                c.tx_hash,
                m.chain_id as i64,
                c.network_name,
                c.block_number as i64,
                c.block_hash,
                m.payer_wallet_name,
                m.payer_address,
                m.payee_address,
                m.payee_name,
                m.payee_name.as_ref().map(|_| "saved_payee"),
                amount,
                c.block_time as i64,
                crate::store::now() as i64,
                m.overridden as i64,
                POLICY_VERSION,
                m.approver,
                m.mandate_id as i64,
                c.cycle,
                c.due_day * 86_400,
            ],
        )?;
        lock_down(&self.path)?;
        Ok(id)
    }

    pub fn mandates(&self, chain_id: u64, payer: Option<&str>) -> Result<Vec<MandateRow>> {
        mandates(&self.conn, chain_id, payer)
    }

    pub fn reserved(&self, chain_id: u64, payee: Address, now: u64) -> Result<U256> {
        reserved(&self.conn, chain_id, payee, now)
    }

    /// What every live mandate of the wallet `payer` can still collect this week (D205).
    pub fn reserved_by_payer(&self, chain_id: u64, payer: Address, now: u64) -> Result<U256> {
        reserved_by_payer(&self.conn, chain_id, payer, now)
    }

    /// How many cycles of a mandate were collected or paid (D140).
    pub fn cycles_paid(&self, chain_id: u64, payer: &str, mandate: u64) -> Result<u32> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM transactions WHERE chain_id = ?1 AND payer_address = ?2 \
             AND schedule_id = ?3 AND status IN ('sent','confirmed')",
            params![chain_id as i64, payer, mandate as i64],
            |r| r.get(0),
        )?)
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Every `meta` entry whose key starts with `prefix`.
    pub fn meta_like(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        meta_like(&self.conn, prefix)
    }

    pub fn drop_meta(&mut self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM meta WHERE key = ?1", params![key])?;
        Ok(())
    }

    pub fn set_meta(&mut self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        lock_down(&self.path)
    }

    pub fn record_hash(&mut self, tx_id: &str, tx_hash: &str) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE transactions SET tx_hash = ?2
             WHERE tx_id = ?1 AND status = 'pending' AND tx_hash IS NULL",
            params![tx_id, tx_hash],
        )?;
        if changed == 0 {
            bail!("history row {tx_id} is not pending without a hash; refusing to change it");
        }
        lock_down(&self.path)?;
        Ok(())
    }
}

impl Reader {
    /// Opens the history read-only. It never takes a write lock and cannot change a row.
    pub fn open(path: &Path) -> Result<Reader> {
        let conn = open_connection(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.pragma_update(None, "query_only", true)?;
        match schema_version(&conn)? {
            0 => bail!(
                "{} has no transaction history yet; run a payment first",
                path.display()
            ),
            v if v == SCHEMA_VERSION => {}
            v => bail!(
                "{} is schema v{v}, but this binary expects v{SCHEMA_VERSION}; run a newer policy-engine once to migrate",
                path.display()
            ),
        }
        Ok(Reader { conn })
    }

    /// The read-only connection, for `query sql`, which adds its own sandbox (D70).
    pub(crate) fn into_connection(self) -> Connection {
        self.conn
    }

    pub fn query(&self, f: &Filter) -> Result<Vec<TxRow>> {
        let mut sql = String::from(
            "SELECT t.tx_id, t.occurred_at,
                    datetime(t.occurred_at, 'unixepoch') AS occurred_utc,
                    t.created_at, t.status, t.chain_id, t.network_name,
                    t.payer_wallet_name, t.payer_address,
                    t.payee_name, t.payee_address,
                    (SELECT GROUP_CONCAT(tt.tag_id, ',')
                       FROM transaction_tags tt WHERE tt.tx_id = t.tx_id) AS tags,
                    t.amount_atomic, t.asset_type, t.token_symbol, t.token_decimals,
                    t.tx_hash, t.block_number, t.gas_used,
                    t.gas_cost_wei, t.total_cost_wei, t.overridden, t.memo,
                    CASE WHEN t.schedule_id IS NOT NULL THEN
                      COALESCE(t.payee_name, t.payee_address) || ' #' || t.schedule_id END AS mandate,
                    CASE WHEN t.cycle IS NOT NULL THEN
                      (t.cycle + 1) || '/' || COALESCE((SELECT m.count FROM mandates m
                         WHERE m.chain_id = t.chain_id AND m.payer_address = t.payer_address
                           AND m.mandate_id = t.schedule_id), '?') END AS cycle
             FROM transactions t",
        );
        let mut clauses: Vec<String> = Vec::new();
        let mut args: Vec<Value> = Vec::new();

        if let Some(since) = f.since {
            clauses.push("t.occurred_at >= ?".into());
            args.push(Value::Integer(since));
        }
        if let Some(until) = f.until {
            clauses.push("t.occurred_at < ?".into());
            args.push(Value::Integer(until));
        }
        if let Some(status) = &f.status {
            clauses.push("t.status = ?".into());
            args.push(Value::Text(status.clone()));
        }
        if let Some(payee) = &f.payee {
            clauses.push(
                "(lower(t.payee_name) = lower(?) OR lower(t.payee_address) = lower(?))".into(),
            );
            args.push(Value::Text(payee.clone()));
            args.push(Value::Text(payee.clone()));
        }
        for tag in &f.tags {
            clauses.push(
                "EXISTS (SELECT 1 FROM transaction_tags x WHERE x.tx_id = t.tx_id AND x.tag_id = ?)"
                    .into(),
            );
            args.push(Value::Text(tag.clone()));
        }
        if let Some(hash) = &f.tx_hash {
            // A payment the node refused lost its hash (`forget_hash`): it is found through
            // the node error recorded under that hash for its run (D103).
            clauses.push(
                "(lower(t.tx_hash) = lower(?) OR (t.tx_hash IS NULL AND t.status = 'abandoned' \
                 AND t.run_id IN (SELECT run_id FROM node_errors WHERE lower(tx_hash) = lower(?))))"
                    .into(),
            );
            args.push(Value::Text(hash.clone()));
            args.push(Value::Text(hash.clone()));
        }

        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY t.occurred_at DESC, t.created_at DESC LIMIT ?");
        args.push(Value::Integer(i64::from(if f.limit == 0 {
            20
        } else {
            f.limit
        })));

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(args), |r| {
            let tags = r
                .get::<_, Option<String>>("tags")?
                .map(|s| s.split(',').map(str::to_string).collect())
                .unwrap_or_default();
            Ok(TxRow {
                tx_id: r.get("tx_id")?,
                occurred_at: r.get("occurred_at")?,
                occurred_utc: r.get("occurred_utc")?,
                created_at: r.get("created_at")?,
                status: r.get("status")?,
                chain_id: r.get("chain_id")?,
                network_name: r.get("network_name")?,
                payer_wallet_name: r.get("payer_wallet_name")?,
                payer_address: r.get("payer_address")?,
                payee_name: r.get("payee_name")?,
                payee_address: r.get("payee_address")?,
                tags,
                amount_atomic: r.get("amount_atomic")?,
                amount_display: String::new(),
                asset_type: r.get("asset_type")?,
                token_symbol: r.get("token_symbol")?,
                token_decimals: r.get("token_decimals")?,
                tx_hash: r.get("tx_hash")?,
                block_number: r.get("block_number")?,
                gas_used: r.get("gas_used")?,
                gas_cost_wei: r.get("gas_cost_wei")?,
                total_cost_wei: r.get("total_cost_wei")?,
                overridden: r.get::<_, i64>("overridden")? != 0,
                memo: r.get("memo")?,
                mandate: r.get("mandate")?,
                cycle: r.get("cycle")?,
                summary: String::new(),
            })
        })?;

        let mut out = Vec::new();
        for row in rows {
            let mut row = row?;
            // Everything shown by `log` comes from the database. Strip control characters so
            // a tampered legacy row or a hostile RPC cannot write terminal escapes.
            row.tx_id = clean(row.tx_id);
            row.occurred_utc = clean(row.occurred_utc);
            row.status = clean(row.status);
            row.network_name = clean(row.network_name);
            row.payer_wallet_name = clean(row.payer_wallet_name);
            row.payer_address = clean(row.payer_address);
            row.payee_name = clean_opt(row.payee_name);
            row.payee_address = clean(row.payee_address);
            row.tags = row.tags.into_iter().map(clean).collect();
            row.tags.sort();
            row.amount_atomic = clean(row.amount_atomic);
            row.asset_type = clean(row.asset_type);
            row.token_symbol = clean_opt(row.token_symbol);
            row.tx_hash = clean_opt(row.tx_hash);
            row.gas_cost_wei = clean_opt(row.gas_cost_wei);
            row.total_cost_wei = clean_opt(row.total_cost_wei);
            row.memo = clean_opt(row.memo);
            row.mandate = clean_opt(row.mandate);
            row.amount_display =
                display_amount(&row.amount_atomic, &row.asset_type, row.token_decimals).replace(
                    " TOKEN",
                    &format!(" {}", row.token_symbol.as_deref().unwrap_or("")),
                );
            row.summary = crate::log::summary(
                &row.status,
                &row.amount_display,
                row.payee_name.as_deref().unwrap_or(&row.payee_address),
                &row.payer_wallet_name,
                &row.network_name,
                &row.tags,
                row.mandate.as_deref().zip(row.cycle.as_deref()),
                row.overridden,
            );
            out.push(row);
        }
        Ok(out)
    }

    pub fn mandates(&self, chain_id: u64, payer: Option<&str>) -> Result<Vec<MandateRow>> {
        mandates(&self.conn, chain_id, payer)
    }

    pub fn payment_requests(
        &self,
        chain_id: u64,
        status: Option<&str>,
    ) -> Result<Vec<PaymentRequestRow>> {
        payment_requests(&self.conn, chain_id, status)
    }

    pub fn meta_like(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        meta_like(&self.conn, prefix)
    }

    pub fn reserved(&self, chain_id: u64, payee: Address, now: u64) -> Result<U256> {
        reserved(&self.conn, chain_id, payee, now)
    }

    /// What every live mandate of the wallet `payer` can still collect this week (D205).
    pub fn reserved_by_payer(&self, chain_id: u64, payer: Address, now: u64) -> Result<U256> {
        reserved_by_payer(&self.conn, chain_id, payer, now)
    }

    /// The decisions that checked one payment (D204): those of its run for its payee.
    pub fn decisions_for_tx(&self, tx_id: &str) -> Result<Vec<DecisionRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT d.decided_at, d.policy_sha256, d.allowed, d.password_verified, d.rules
             FROM policy_decisions d JOIN transactions t
               ON t.run_id = d.run_id AND lower(t.payee_address) = lower(d.payee_address)
             WHERE t.tx_id = ?1 ORDER BY d.id",
        )?;
        let rows = stmt.query_map(params![tx_id], |r| {
            let rules: String = r.get(4)?;
            Ok(DecisionRow {
                decided_at: r.get(0)?,
                policy_sha256: r.get(1)?,
                allowed: r.get(2)?,
                password_verified: r.get(3)?,
                rules: serde_json::from_str(&rules).unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn chain_transfers(&self, f: &ChainFilter) -> Result<Vec<ChainRow>> {
        chain_rows(&self.conn, f)
    }

    pub fn count_chain_transfers(&self, f: &ChainFilter) -> Result<u64> {
        chain_count(&self.conn, f)
    }

    pub fn by_hash(&self, hash: &str) -> Result<Option<TxRow>> {
        Ok(self
            .query(&Filter {
                tx_hash: Some(hash.to_string()),
                limit: 1,
                ..Default::default()
            })?
            .into_iter()
            .next())
    }

    pub fn attachments(&self, tx_id: &str) -> Result<Vec<AttachmentRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT attachment_id, filename, filetype, path, sha256, size
             FROM attachments WHERE tx_id = ?1 ORDER BY filename",
        )?;
        let rows = stmt.query_map(params![tx_id], |r| {
            Ok(AttachmentRow {
                attachment_id: clean(r.get(0)?),
                filename: clean(r.get(1)?),
                filetype: clean(r.get(2)?),
                path: clean(r.get(3)?),
                sha256: clean(r.get(4)?),
                size: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The saved receipt JSON of `hash`, if any (D103).
    pub fn receipt_json(&self, hash: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT raw FROM receipts WHERE tx_hash = ?1",
                params![hash],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Node errors for `hash` and for every hash the same payment went out under (its
    /// speed-ups and cancels), oldest first (D103).
    pub fn node_errors(&self, hash: &str) -> Result<Vec<NodeError>> {
        let mut stmt = self.conn.prepare(
            "SELECT at, tx_hash, stage, message, datetime(at, 'unixepoch') FROM node_errors
             WHERE tx_hash = ?1 OR tx_hash IN (
               SELECT tx_hash FROM broadcasts WHERE first_hash =
                 (SELECT first_hash FROM broadcasts WHERE tx_hash = ?1))
             ORDER BY at, error_id",
        )?;
        let rows = stmt.query_map(params![hash], |r| {
            Ok(NodeError {
                at: r.get(0)?,
                tx_hash: r.get::<_, Option<String>>(1)?.map(clean),
                stage: clean(r.get(2)?),
                message: clean(r.get(3)?),
                at_utc: clean(r.get(4)?),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The latest responses, newest first (D103). `limit` 0 = 20, at most 200.
    pub fn responses(&self, limit: u32) -> Result<Vec<ResponseRow>> {
        let limit = if limit == 0 { 20 } else { limit.min(200) };
        let mut stmt = self.conn.prepare(
            "SELECT at, re, kind, run_ids, peer, ok, code, message, truncated,
                    datetime(at, 'unixepoch') FROM responses
             ORDER BY at DESC, response_id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], |r| {
            let runs: String = r.get(3)?;
            Ok(ResponseRow {
                at: r.get(0)?,
                re: clean(r.get(1)?),
                kind: clean(r.get(2)?),
                run_ids: serde_json::from_str(&runs).unwrap_or_default(),
                peer: r.get::<_, Option<String>>(4)?.map(clean),
                ok: r.get::<_, i64>(5)? != 0,
                code: clean(r.get(6)?),
                message: clean(r.get(7)?),
                truncated: r.get::<_, i64>(8)? != 0,
                at_utc: clean(r.get(9)?),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn list_tags(&self) -> Result<Vec<TagRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT g.tag_id, g.display_name, g.is_active,
                    (SELECT COUNT(*) FROM transaction_tags tt WHERE tt.tag_id = g.tag_id)
             FROM tags g ORDER BY g.tag_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(TagRow {
                tag_id: clean(r.get(0)?),
                display_name: clean(r.get(1)?),
                is_active: r.get::<_, i64>(2)? != 0,
                tx_count: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Let SQLite parse a date so the CLI does not carry its own calendar code.
    pub fn epoch(&self, date: &str, modifier: Option<&str>) -> Result<i64> {
        epoch_on(&self.conn, date, modifier)
    }
}

/// Unix seconds of the UTC date `YYYY-MM-DD`, moved by an SQLite `modifier` (`+1 day`), as
/// SQLite reads it. A date that doesn't exist (`2026-02-31`, which SQLite would read as 3
/// March) is refused.
fn epoch_on(conn: &Connection, date: &str, modifier: Option<&str>) -> Result<i64> {
    let (text, normal): (Option<String>, Option<String>) = conn.query_row(
        "SELECT strftime('%s', ?1, coalesce(?2, '+0 days')), date(?1)",
        params![date, modifier],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if normal.as_deref() != Some(date) {
        bail!("{date:?} is not a date");
    }
    let text = text.ok_or_else(|| anyhow!("{date:?} is not a date"))?;
    text.parse()
        .with_context(|| format!("SQLite returned {text:?} for {date:?}"))
}

/// [`Reader::epoch`] without a history: an in-memory SQLite reads the date the same way.
pub fn epoch(date: &str, modifier: Option<&str>) -> Result<i64> {
    epoch_on(&Connection::open_in_memory()?, date, modifier)
}

/// `t` as `YYYY-MM-DD HH:MM:SS` UTC, as SQLite's `datetime(t, 'unixepoch')` writes it.
pub fn utc(t: i64) -> Result<String> {
    Ok(Connection::open_in_memory()?.query_row(
        "SELECT datetime(?1, 'unixepoch')",
        params![t],
        |r| r.get(0),
    )?)
}

fn meta_like(conn: &Connection, prefix: &str) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT key, value FROM meta WHERE substr(key, 1, length(?1)) = ?1 ORDER BY key",
    )?;
    let rows = stmt
        .query_map(params![prefix], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn payment_requests(
    conn: &Connection,
    chain_id: u64,
    status: Option<&str>,
) -> Result<Vec<PaymentRequestRow>> {
    let mut stmt = conn.prepare(
        "SELECT request_id, wallet_name, to_address, counterparty_name, counterparty_address,
                amount_wei, uri, status, created_at, settled_at, asset
         FROM payment_requests WHERE chain_id = ?1 AND (?2 IS NULL OR status = ?2)
         ORDER BY request_id DESC",
    )?;
    let rows = stmt
        .query_map(params![chain_id as i64, status], |r| {
            Ok(PaymentRequestRow {
                id: r.get(0)?,
                wallet_name: clean(r.get(1)?),
                to_address: r.get(2)?,
                counterparty_name: clean_opt(r.get(3)?),
                counterparty_address: r.get(4)?,
                amount_wei: r.get(5)?,
                uri: r.get(6)?,
                status: r.get(7)?,
                created_at: r.get(8)?,
                settled_at: r.get(9)?,
                asset: clean_opt(r.get(10)?),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn mandates(conn: &Connection, chain_id: u64, payer: Option<&str>) -> Result<Vec<MandateRow>> {
    let mut stmt = conn.prepare(
        "SELECT chain_id, payer_address, mandate_id, payer_wallet_name, payee_address, payee_name,
                amount_atomic, cap_atomic, every_days, start_day, count, status, overridden,
                request_sha256, approver, created_at, created_tx_hash, contract_address, align_days
         FROM mandates WHERE chain_id = ?1 AND (?2 IS NULL OR payer_address = ?2)
         ORDER BY payer_address, mandate_id",
    )?;
    let rows = stmt
        .query_map(params![chain_id as i64, payer], |r| {
            Ok(MandateRow {
                chain_id: r.get::<_, i64>(0)? as u64,
                payer_address: r.get(1)?,
                mandate_id: r.get::<_, i64>(2)? as u64,
                payer_wallet_name: clean(r.get(3)?),
                payee_address: r.get(4)?,
                payee_name: clean_opt(r.get(5)?),
                amount_atomic: r.get(6)?,
                cap_atomic: r.get(7)?,
                every_days: r.get(8)?,
                start_day: r.get(9)?,
                count: r.get(10)?,
                status: r.get(11)?,
                overridden: r.get::<_, i64>(12)? != 0,
                request_sha256: r.get(13)?,
                approver: clean_opt(r.get(14)?),
                created_at: r.get(15)?,
                created_tx_hash: r.get(16)?,
                contract_address: r.get(17)?,
                align_days: r.get(18)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// What `payee`'s live (active or paused) mandates still owe in cycles due less than a week
/// either side of `now` (plus, ahead, the mandate's `align_days`, since one run can pay that
/// early): money the payee can collect, without asking, inside any weekly window that also
/// holds a payment made now. Added to the payee's week total for caps.
/// ponytail: counts the 14 days around `now`, more than any one window holds, and a cycle
/// skipped on resume until it is a week old; both only err toward refusing.
fn reserved(conn: &Connection, chain_id: u64, payee: Address, now: u64) -> Result<U256> {
    let payee = format!("{payee:#x}");
    reserved_where(conn, chain_id, now, |m| m.payee_address == payee)
}

/// What every live mandate of `payer` can still collect this week (D205): the wallet-wide
/// counterpart of `reserved`.
fn reserved_by_payer(conn: &Connection, chain_id: u64, payer: Address, now: u64) -> Result<U256> {
    let payer = format!("{payer:#x}");
    reserved_where(conn, chain_id, now, |m| {
        m.payer_address.eq_ignore_ascii_case(&payer)
    })
}

fn reserved_where(
    conn: &Connection,
    chain_id: u64,
    now: u64,
    pick: impl Fn(&MandateRow) -> bool,
) -> Result<U256> {
    let week = crate::store::WEEK_SECS as i64;
    let now = now as i64;
    let mut collected =
        conn.prepare("SELECT cycle FROM transactions WHERE chain_id = ?1 AND payer_address = ?2 AND schedule_id = ?3")?;
    let mut total = U256::ZERO;
    for m in mandates(conn, chain_id, None)? {
        if !pick(&m) || !matches!(m.status.as_str(), "active" | "paused") {
            continue;
        }
        let paid: HashSet<u32> = collected
            .query_map(
                params![chain_id as i64, m.payer_address, m.mandate_id as i64],
                |r| r.get(0),
            )?
            .collect::<rusqlite::Result<_>>()?;
        let amount = U256::from_str_radix(&m.amount_atomic, 10)?;
        let ahead = week + i64::from(m.align_days) * 86_400;
        for n in 0..m.count {
            let due = m.due_day(n) * 86_400;
            if due >= now + ahead {
                break;
            }
            if due > now - week && !paid.contains(&n) {
                total = total.saturating_add(amount);
            }
        }
    }
    Ok(total)
}

fn clean(s: String) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

fn clean_opt(s: Option<String>) -> Option<String> {
    s.map(clean)
}

fn display_amount(amount: &str, asset: &str, decimals: Option<i64>) -> String {
    let Ok(raw) = U256::from_str_radix(amount, 10) else {
        return amount.to_string();
    };
    let digits = match asset {
        "native" => 18,
        _ => match decimals {
            Some(d) if (0..=19).contains(&d) => d as usize,
            _ => return amount.to_string(),
        },
    };
    // A token row is named by its symbol, filled in by the caller (D187).
    let symbol = if asset == "native" { "ETH" } else { "TOKEN" };
    format!("{} {symbol}", fmt_units(raw, digits))
        .trim_end()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::LedgerEntry;

    #[test]
    fn concurrent_first_opens_migrate_once() {
        let path = temp_path("concurrent-migrations");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    Writer::open(&path)
                        .map(|_| ())
                        .map_err(|e| format!("{e:#}"))
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap().unwrap();
        }
        assert_eq!(
            schema_version(&Connection::open(&path).unwrap()).unwrap(),
            SCHEMA_VERSION
        );
    }

    fn temp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pe-storage-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("history.db")
    }

    fn tx<'a>(tags: &'a [String], amount: U256) -> NewTx<'a> {
        NewTx {
            run_id: "run-test",
            input_filename: Some("output.json"),
            input_filetype: Some("json"),
            chain_id: 11_155_111,
            network_name: "sepolia",
            payer_wallet_name: "savings",
            payer_address: Address::repeat_byte(1),
            payee_address: Address::repeat_byte(0xa),
            payee_name: Some("alice"),
            payee_name_source: Some("saved_payee"),
            counterparty_type: None,
            memo: None,
            amount_wei: amount,
            amount_gwei: crate::caps::amount_gwei(amount).ok(),
            occurred_at: 1_000_000,
            overridden: false,
            breaches: &[],
            tx_cap_wei: None,
            weekly_cap_wei: None,
            week_total_before_wei: U256::ZERO,
            policy_version: POLICY_VERSION,
            approver: Some("tester"),
            tags,
            token: None,
        }
    }

    /// A history this branch wrote before merging its base (v8 = `chain_transfers`) gets the
    /// base's v8 and v9 tables, and the v10 step merges the rows an older sync stored for
    /// EIP-7708 logs (token 0xff…fe): the copy of an ETH row goes, a lone log becomes the ETH
    /// row, and the view counts each once.
    // regression: D148, D150
    #[test]
    fn a_pre_merge_v8_history_gets_the_base_tables_and_its_7708_copies_merged() {
        let path = temp_path("7708");
        let log = "0xfffffffffffffffffffffffffffffffffffffffe";
        Writer::open(&path).unwrap();
        {
            let conn = Connection::open(&path).unwrap();
            // What this branch wrote before it merged its base: v8 meant `chain_transfers`,
            // without the base's v8 tables (receipts...) and v9 changes.
            conn.execute_batch(
                "DROP TABLE receipts; DROP TABLE node_errors; DROP TABLE responses;
                 DROP TABLE request_meta_derived; ALTER TABLE mandates DROP COLUMN align_days;
                 PRAGMA user_version = 8;",
            )
            .unwrap();
            let row = |hash: &str, token: &str, asset: &str, wei: &str, gwei: Option<i64>| {
                conn.execute(
                    "INSERT INTO chain_transfers (chain_id, wallet_name, wallet_address, direction,
                       tx_hash, from_address, to_address, counterparty_address, asset,
                       token_address, amount_atomic, amount_gwei, block_number, block_time,
                       fetched_at)
                     VALUES (1, 'savings', '0x01', 'in', ?1, '0x02', '0x01', '0x02', ?2, ?3, ?4,
                       ?5, 7, 7, 7)",
                    params![hash, asset, token, wei, gwei],
                )
                .unwrap();
            };
            // An ETH transfer and its log copy; a log alone (500 ETH: over i64 wei).
            row("0xaa", "", "ETH", "100000000000000", Some(100_000));
            row("0xaa", log, "token", "100000000000000", None);
            row("0xbb", log, "token", "500000000000000000000", None);
        }
        let w = Writer::open(&path).unwrap();
        let rows = w
            .chain_transfers(&ChainFilter {
                chain_id: 1,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(rows.len(), 2, "{rows:#?}");
        assert!(
            rows.iter()
                .all(|r| r.asset == "ETH" && r.token_address.is_empty())
        );
        let gwei: i64 = w
            .conn
            .query_row(
                "SELECT sum(amount_gwei) FROM all_transfers WHERE direction = 'in'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(gwei, 100_000 + 500_000_000_000);
        for t in [
            "receipts",
            "node_errors",
            "responses",
            "request_meta_derived",
        ] {
            assert!(has_table(&w.conn, t).unwrap(), "{t}");
        }
        assert_eq!(schema_version(&w.conn).unwrap(), SCHEMA_VERSION);
        drop(w);
        // Opening again changes nothing.
        Writer::open(&path).unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_v1_history_migrates_and_a_batch_shares_one_hash() {
        let path = temp_path("v1");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&SCHEMA.replace(
                "  tx_hash               TEXT,",
                "  tx_hash               TEXT UNIQUE,",
            ))
            .unwrap();
            conn.execute(
                "INSERT INTO transactions (tx_id, run_id, chain_id, network_name, status,
                   payer_wallet_name, payer_address, payee_address, asset_type, amount_atomic,
                   occurred_at, created_at, tx_hash)
                 VALUES ('old', 'r', 1, 'anvil', 'sent', 'savings', '0x1', '0x2', 'native', '5',
                   1, 1, '0xold')",
                [],
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
        }
        let mut w = Writer::open(&path).unwrap();
        w.add_tag("food").unwrap();
        let tags = vec!["food".to_string()];
        let a = w.reserve(&tx(&tags, U256::from(1u64))).unwrap();
        let b = w.reserve(&tx(&tags, U256::from(2u64))).unwrap();
        w.record_hash(&a, "0xab").unwrap();
        w.record_hash(&b, "0xab").unwrap();
        w.record_nonce(&b, 7).unwrap();
        assert_eq!(
            w.nonce_of(&b).unwrap(),
            Some((Address::repeat_byte(1).to_string(), 7))
        );
        assert_eq!(w.nonce_of(&a).unwrap(), None);
        let r = Reader::open(&path).unwrap();
        let both = r
            .query(&Filter {
                tx_hash: Some("0xab".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].tags, vec!["food"]);
        // The row from v1 is still there.
        let old = r
            .query(&Filter {
                tx_hash: Some("0xold".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(old[0].tx_id, "old");
    }

    /// D150: the engine paying one of the user's own wallets keeps the receiving wallet's
    /// `in` row (only the sender's copy is the engine's own); `failed` filters reverted
    /// transfers; a row without a block time is in no time range and has no `at`.
    // regression: D150, D154
    #[test]
    fn chain_rows_keep_the_receiving_side_and_filter_failed_and_unknown_times() {
        let path = temp_path("chain-sides");
        let mut w = Writer::open(&path).unwrap();
        let (savings, travel) = (Address::repeat_byte(1), Address::repeat_byte(0xa));
        let chain = 11_155_111;
        let hash = format!("0x{}", "AB".repeat(32));
        let id = w.reserve(&tx(&[], U256::from(5u64))).unwrap();
        w.record_hash(&id, &hash).unwrap();
        let row =
            |wallet: Address, dir: &'static str, n: u8, time: Option<u64>, failed| ChainTransfer {
                wallet_name: if wallet == savings {
                    "savings"
                } else {
                    "travel"
                }
                .into(),
                wallet_address: wallet,
                direction: dir,
                tx_hash: if n == 0 {
                    hash.clone()
                } else {
                    format!("0x{}", format!("{n:02x}").repeat(32))
                },
                from: if dir == "in" { savings } else { wallet },
                to: Some(if dir == "in" { wallet } else { travel }),
                counterparty_name: None,
                token: None,
                asset: "ETH".into(),
                token_decimals: None,
                amount: U256::from(5_000_000_000u64),
                block: Some(10 + u64::from(n)),
                time,
                failed,
            };
        // The engine's payment, seen from both of the user's wallets.
        w.replace_chain_transfers(
            chain,
            savings,
            Some((0, None)),
            &[
                row(savings, "out", 0, Some(1_000), false),
                // A reverted send from another app, and one the indexer gave no time for.
                row(savings, "out", 1, Some(2_000), true),
                row(savings, "out", 2, None, false),
            ],
        )
        .unwrap();
        w.replace_chain_transfers(
            chain,
            travel,
            Some((0, None)),
            &[row(travel, "in", 0, Some(1_000), false)],
        )
        .unwrap();

        let f = ChainFilter {
            chain_id: chain,
            limit: 10,
            ..Default::default()
        };
        // Item 9: the sender's copy is the engine's, the receiver's isn't.
        let unsynced = w
            .chain_transfers(&ChainFilter {
                unsynced: true,
                ..f.clone()
            })
            .unwrap();
        assert!(
            unsynced
                .iter()
                .any(|r| r.direction == "in" && r.wallet_name == "travel")
        );
        // The engine's row is still pending, so (as in all_transfers) the mined chain row isn't
        // the engine's yet; it is once the engine records the payment as sent, below.
        let chain_out = |w: &Writer| {
            w.chain_transfers(&ChainFilter {
                unsynced: true,
                ..f.clone()
            })
            .unwrap()
            .iter()
            .any(|r| r.tx_hash == hash.to_lowercase() && r.direction == "out")
        };
        assert!(chain_out(&w));
        let ins: i64 = w
            .conn
            .query_row(
                "SELECT count(*) FROM all_transfers WHERE direction = 'in'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            ins, 0,
            "a payment between the user's wallets is not money received"
        );
        let outs: i64 = w
            .conn
            .query_row(
                "SELECT count(*) FROM all_transfers WHERE direction = 'out' AND lower(tx_hash) = ?1",
                params![hash.to_lowercase()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(outs, 1, "the payment is counted once on the sending side");
        // The engine's row is still pending: the mined chain row stands in for it, and gives
        // way once the engine records the payment as sent.
        let source = |w: &Writer| -> String {
            w.conn
                .query_row(
                    "SELECT source FROM all_transfers WHERE direction = 'out' AND lower(tx_hash) = ?1",
                    params![hash.to_lowercase()],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(source(&w), "chain");
        w.conn
            .execute(
                "UPDATE transactions SET status = 'sent' WHERE tx_id = ?1",
                params![id],
            )
            .unwrap();
        assert_eq!(source(&w), "engine");
        assert!(!chain_out(&w));

        // Names follow the store: saved after the sync, then removed.
        let name_of_out = |w: &Writer| -> Option<String> {
            w.conn
                .query_row(
                    "SELECT counterparty_name FROM chain_transfers WHERE tx_hash = ?1",
                    params![format!("0x{}", "01".repeat(32))],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(name_of_out(&w), None);
        w.name_chain_counterparties(&[(travel, "trips".into()), (travel, "travel".into())])
            .unwrap();
        assert_eq!(name_of_out(&w).as_deref(), Some("trips"));
        w.name_chain_counterparties(&[]).unwrap();
        assert_eq!(name_of_out(&w), None);

        // Item 10: confirmed and reverted.
        let failed = w
            .chain_transfers(&ChainFilter {
                failed: Some(true),
                ..f.clone()
            })
            .unwrap();
        assert_eq!(failed.len(), 1);
        assert!(failed[0].failed);
        let ok = w
            .chain_transfers(&ChainFilter {
                failed: Some(false),
                ..f.clone()
            })
            .unwrap();
        assert!(ok.iter().all(|r| !r.failed) && ok.len() == 3);

        // Item 11: no block time, no time range, no `at`.
        let since = w
            .chain_transfers(&ChainFilter {
                since: Some(0),
                ..f.clone()
            })
            .unwrap();
        assert_eq!(since.len(), 3);
        assert!(since.iter().all(|r| r.block_time.is_some()));
        let at: Option<i64> = w
            .conn
            .query_row(
                "SELECT at FROM all_transfers WHERE source = 'chain' AND tx_hash = ?1",
                params![format!("0x{}", "02".repeat(32))],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(at, None);

        // The count is count(*) over the same filter.
        assert_eq!(
            chain_count(
                &w.conn,
                &ChainFilter {
                    unsynced: true,
                    ..f.clone()
                }
            )
            .unwrap(),
            w.chain_transfers(&ChainFilter {
                unsynced: true,
                ..f.clone()
            })
            .unwrap()
            .len() as u64
        );
        // The hash match can use the expression index.
        let plan: Vec<String> = w
            .conn
            .prepare("EXPLAIN QUERY PLAN SELECT 1 FROM transactions t WHERE lower(t.tx_hash) = 'x'")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plan.iter().any(|p| p.contains("ix_tx_hash_lower")),
            "{plan:?}"
        );
        drop(w);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reserve_query_and_settle() {
        let path = temp_path("roundtrip");
        let mut w = Writer::open(&path).unwrap();
        w.add_tag("food").unwrap();
        let tags = vec!["food".to_string()];
        let id = w
            .reserve(&tx(&tags, U256::from(5_000_000_000_000_000_000u64)))
            .unwrap();

        let r = Reader::open(&path).unwrap();
        let rows = r
            .query(&Filter {
                tags: vec!["food".into()],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].tx_id, id);
        assert_eq!(rows[0].status, "pending");
        assert_eq!(rows[0].tags, vec!["food"]);
        assert!(rows[0].amount_display.starts_with('5'));

        w.settle(
            &id,
            &Receipt {
                tx_hash: "0xabc".into(),
                block: 7,
                gas_used: 21_000,
                gas_price_wei: Some(U256::from(2u64)),
                success: true,
                raw: None,
            },
            Some(21_000),
            Some(U256::from(3u64)),
        )
        .unwrap();
        let rows = r.query(&Filter::default()).unwrap();
        assert_eq!(rows[0].status, "sent");
        assert_eq!(rows[0].tx_hash.as_deref(), Some("0xabc"));
        assert_eq!(rows[0].gas_cost_wei.as_deref(), Some("42000"));

        // A settled row is immutable: a late or hostile reconcile must not overwrite it.
        let err = w
            .settle(
                &id,
                &Receipt {
                    tx_hash: "0xdef".into(),
                    block: 8,
                    gas_used: 21_000,
                    gas_price_wei: None,
                    success: false,
                    raw: None,
                },
                None,
                None,
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("no longer pending"), "{err}");
    }

    #[test]
    fn unknown_tags_are_rejected() {
        let path = temp_path("unknown-tag");
        let mut w = Writer::open(&path).unwrap();
        let tags = vec!["nope".to_string()];
        let err = w
            .reserve(&tx(&tags, U256::from(1u64)))
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown tag"), "{err}");
    }

    #[test]
    fn hiding_a_tag_blocks_new_use_but_keeps_history() {
        let path = temp_path("hidden-tag");
        let mut w = Writer::open(&path).unwrap();
        w.add_tag("food").unwrap();
        let tags = vec!["food".to_string()];
        w.reserve(&tx(&tags, U256::from(1u64))).unwrap();
        w.set_tag_active("food", false).unwrap();
        assert!(!w.tag_exists("food").unwrap());
        assert!(
            w.reserve(&tx(&tags, U256::from(1u64)))
                .unwrap_err()
                .to_string()
                .contains("unknown tag")
        );
        let r = Reader::open(&path).unwrap();
        assert_eq!(
            r.query(&Filter {
                tags: vec!["food".into()],
                ..Default::default()
            })
            .unwrap()
            .len(),
            1
        );
        assert!(w.set_tag_active(DEFAULT_TAG, false).is_err());
    }

    #[test]
    fn reader_cannot_write() {
        let path = temp_path("readonly");
        Writer::open(&path).unwrap();
        let r = Reader::open(&path).unwrap();
        let err = r
            .conn
            .execute("DELETE FROM transactions", [])
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("readonly") || err.contains("read-only"),
            "{err}"
        );
    }

    #[test]
    fn a_recorded_hash_makes_a_failed_send_reconcilable() {
        let path = temp_path("record-hash");
        let mut w = Writer::open(&path).unwrap();
        let tags = vec![DEFAULT_TAG.to_string()];
        let id = w.reserve(&tx(&tags, U256::from(3u64))).unwrap();
        // `pending` skips rows from the last `older_than` seconds; backdate this one.
        let old = crate::store::now().saturating_sub(10) as i64;
        w.conn
            .execute(
                "UPDATE transactions SET created_at = ?1 WHERE tx_id = ?2",
                params![old, id],
            )
            .unwrap();
        assert!(
            w.pending(11_155_111, 0).unwrap().is_empty(),
            "no hash, nothing to check"
        );

        let hash = format!("0x{}", "c".repeat(64));
        w.record_hash(&id, &hash).unwrap();
        let p = w.pending(11_155_111, 0).unwrap();
        assert_eq!(
            (p[0].tx_id.as_str(), p[0].tx_hash.as_str()),
            (id.as_str(), hash.as_str())
        );
        assert!(
            w.record_hash(&id, &hash).is_err(),
            "a hash is never overwritten"
        );

        let receipt = Receipt {
            tx_hash: hash.clone(),
            block: 1,
            gas_used: 1,
            gas_price_wei: None,
            success: true,
            raw: None,
        };
        w.settle(&id, &receipt, None, None).unwrap();
        assert!(
            w.record_hash(&id, &hash).is_err(),
            "a settled row is never changed"
        );
        assert!(w.pending(11_155_111, 0).unwrap().is_empty());
    }

    #[test]
    fn only_a_pending_row_is_abandoned() {
        let path = temp_path("abandon");
        let mut w = Writer::open(&path).unwrap();
        let tags = vec![DEFAULT_TAG.to_string()];
        let id = w.reserve(&tx(&tags, U256::from(3u64))).unwrap();
        w.reserve(&tx(&tags, U256::from(4u64))).unwrap();
        w.abandon(&id).unwrap();
        let rows = Reader::open(&path)
            .unwrap()
            .query(&Filter::default())
            .unwrap();
        let status = |want: &str| {
            rows.iter()
                .find(|r| r.tx_id == want)
                .unwrap()
                .status
                .clone()
        };
        assert_eq!(status(&id), "abandoned");
        assert_eq!(rows.iter().filter(|r| r.status == "pending").count(), 1);
        assert!(w.abandon(&id).is_err(), "an abandoned row stays abandoned");
    }

    #[test]
    fn legacy_ledger_is_imported_once() {
        let path = temp_path("legacy");
        let mut w = Writer::open(&path).unwrap();
        let entries = vec![LedgerEntry {
            payer: None,
            id: 1,
            chain_id: 11_155_111,
            payee: Address::repeat_byte(0xb),
            wei: U256::from(9u64),
            timestamp: 1_000_000,
            status: Status::Sent,
            tx_hash: Some("0xdead".into()),
            overridden: true,
            request: None,
            history_id: None,
            asset: None,
        }];
        w.import_legacy(&entries).unwrap();
        w.import_legacy(&entries).unwrap();
        let r = Reader::open(&path).unwrap();
        let rows = r.query(&Filter::default()).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].tx_id, "legacy-1");
        assert!(rows[0].overridden);
    }

    #[test]
    fn pending_is_filtered_by_chain() {
        let path = temp_path("pending-chain");
        let mut w = Writer::open(&path).unwrap();
        let tags = [DEFAULT_TAG.to_string()];
        let a = w.reserve(&tx(&tags, U256::from(1u64))).unwrap();
        let mut other = tx(&tags, U256::from(2u64));
        other.chain_id = 31_337;
        other.network_name = "anvil";
        let b = w.reserve(&other).unwrap();
        // The normal write path has no hash while pending; force the state a legacy row or
        // a future partial settle would leave behind.
        let old = crate::store::now().saturating_sub(10) as i64;
        w.conn
            .execute(
                "UPDATE transactions SET tx_hash = ?1, created_at = ?2 WHERE tx_id = ?3",
                params![format!("0x{}", "a".repeat(64)), old, a],
            )
            .unwrap();
        w.conn
            .execute(
                "UPDATE transactions SET tx_hash = ?1, created_at = ?2 WHERE tx_id = ?3",
                params![format!("0x{}", "b".repeat(64)), old, b],
            )
            .unwrap();
        let sepolia = w.pending(11_155_111, 0).unwrap();
        assert_eq!(sepolia.len(), 1);
        assert_eq!(sepolia[0].tx_id, a);
        let anvil = w.pending(31_337, 0).unwrap();
        assert_eq!(anvil.len(), 1);
        assert_eq!(anvil[0].tx_id, b);
    }

    #[cfg(unix)]
    // regression: D65
    #[test]
    fn wal_and_shm_are_0600_in_a_shared_directory() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("pe-storage-{}-wal", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.join("history.db");
        let mut w = Writer::open(&path).unwrap();
        w.reserve(&tx(&[DEFAULT_TAG.to_string()], U256::from(1u64)))
            .unwrap();

        let mut checked = 0;
        for suffix in ["-wal", "-shm"] {
            let mut name = path.as_os_str().to_os_string();
            name.push(suffix);
            let p = PathBuf::from(name);
            if p.exists() {
                let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "{p:?} must not be world-readable");
                checked += 1;
            }
        }
        assert!(checked > 0, "SQLite should have created a WAL file");
        drop(w);
        let _ = fs::remove_dir_all(&dir);
    }

    // regression: D65
    #[test]
    fn control_characters_never_reach_the_terminal() {
        let path = temp_path("clean");
        let mut w = Writer::open(&path).unwrap();
        let entries = vec![LedgerEntry {
            payer: None,
            id: 1,
            chain_id: 11_155_111,
            payee: Address::repeat_byte(0xc),
            wei: U256::from(1u64),
            timestamp: 1_000_000,
            status: Status::Sent,
            tx_hash: Some("\u{1b}[31mred".into()),
            overridden: false,
            request: None,
            history_id: None,
            asset: None,
        }];
        w.import_legacy(&entries).unwrap();
        let r = Reader::open(&path).unwrap();
        let rows = r.query(&Filter::default()).unwrap();
        let hash = rows[0].tx_hash.as_deref().unwrap();
        assert!(!hash.contains('\u{1b}'), "escape survived: {hash:?}");
    }

    fn mandate(id: u64) -> MandateRow {
        MandateRow {
            chain_id: 31337,
            payer_address: "0x0101010101010101010101010101010101010101".into(),
            mandate_id: id,
            payer_wallet_name: "savings".into(),
            payee_address: "0x0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a".into(),
            payee_name: Some("alice".into()),
            amount_atomic: "100".into(),
            cap_atomic: "150".into(),
            every_days: 7,
            start_day: 20_000,
            count: 12,
            status: "active".into(),
            overridden: false,
            request_sha256: Some("ab".repeat(32)),
            approver: Some("tester".into()),
            created_at: 1,
            created_tx_hash: Some("0xc0".into()),
            contract_address: None,
            align_days: 0,
        }
    }

    #[test]
    fn a_v4_history_migrates_to_v5_and_keeps_its_events() {
        let path = temp_path("v4");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        {
            let conn = Connection::open(&path).unwrap();
            migrate(&conn).unwrap();
            conn.execute_batch(&format!(
                "{V4} PRAGMA user_version = 4;
                 INSERT INTO mandate_events VALUES (31337, '0x1', 1, 'created', '0xc0', '7', 'me', 5);"
            ))
            .unwrap();
        }
        let mut w = Writer::open(&path).unwrap();
        assert_eq!(schema_version(&w.conn).unwrap(), SCHEMA_VERSION);
        let kept: (String, Option<String>) = w
            .conn
            .query_row(
                "SELECT gas_cost_wei, amount_wei FROM mandate_events WHERE tx_hash = '0xc0'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(kept, ("7".into(), None));
        let key = (31337, "0x1");
        let one = Some(U256::from(1u64));
        assert!(
            w.payer_event(key, 0, "deposit", "0xd", None, one, 6)
                .unwrap()
        );
        assert!(
            !w.payer_event(key, 0, "deposit", "0xd", None, one, 6)
                .unwrap()
        );
        assert!(w.payer_event(key, 0, "lunch", "0xd", None, one, 6).is_err());
        let mut m = mandate(1_000_001);
        m.contract_address = Some("0x0202020202020202020202020202020202020202".into());
        w.add_mandate(&m).unwrap();
        assert_eq!(w.mandates(31337, None).unwrap()[0], m);
    }

    fn cycle<'a>(m: &'a MandateRow, n: u32, hash: &'a str) -> Cycle<'a> {
        Cycle {
            mandate: m,
            network_name: "anvil",
            cycle: n,
            due_day: m.start_day + 7 * i64::from(n),
            amount_wei: U256::from(100u64),
            tx_hash: hash,
            block_number: 9,
            block_hash: Some("0xb9"),
            block_time: 1_728_000_123,
        }
    }

    /// A v6 history gains `payment_requests`; a request is listed, looked for, then settled
    /// once.
    #[test]
    fn a_v6_history_migrates_to_v7_and_settles_a_request_once() {
        let path = temp_path("v6");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        {
            let conn = Connection::open(&path).unwrap();
            migrate(&conn).unwrap();
            conn.execute_batch(&format!(
                "{V4} {V5} {V6} PRAGMA user_version = {V6_VERSION};"
            ))
            .unwrap();
        }
        let mut w = Writer::open(&path).unwrap();
        assert_eq!(schema_version(&w.conn).unwrap(), SCHEMA_VERSION);
        w.add_request(&NewRequest {
            run_id: "r1",
            requested_at: 1,
            intent: "request",
            sha256: "00",
            approver: None,
        })
        .unwrap();
        let new = NewPaymentRequest {
            run_id: "r1",
            chain_id: 31337,
            wallet_name: "savings",
            to_address: Address::with_last_byte(1),
            counterparty_name: Some("alice"),
            counterparty_address: Address::with_last_byte(2),
            amount_wei: U256::from(1_500_000_000u64),
            asset: None,
            uri: "ethereum:0x01@31337?value=1500000000",
        };
        let first = w.add_payment_request(&new).unwrap();
        let second = w.add_payment_request(&new).unwrap();
        let usdt = w
            .add_payment_request(&NewPaymentRequest {
                asset: Some("USDT"),
                ..new
            })
            .unwrap();
        let all = w.payment_requests(31337, None).unwrap();
        assert_eq!(all[0].id, usdt);
        assert_eq!(all[0].asset.as_deref(), Some("USDT"));
        assert_eq!(all[1].asset, None);
        assert!(w.settle_payment_request(31337, usdt, "cancelled").unwrap());
        let open = w.payment_requests(31337, Some("pending")).unwrap();
        assert_eq!(
            open.iter().map(|r| r.id).collect::<Vec<_>>(),
            [second, first]
        );
        assert_eq!(
            open[1].counterparty_address,
            format!("{:#x}", Address::with_last_byte(2))
        );
        let gwei: i64 = w
            .conn
            .query_row(
                "SELECT amount_gwei FROM payment_requests WHERE request_id = ?1",
                [first],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(gwei, 2, "rounded up");

        assert!(w.settle_payment_request(31337, first, "paid").unwrap());
        assert!(!w.settle_payment_request(31337, first, "cancelled").unwrap());
        assert!(
            !w.settle_payment_request(1, second, "cancelled").unwrap(),
            "other chain"
        );
        assert!(
            w.settle_payment_request(31337, second, "cancelled")
                .unwrap()
        );
        let rows = Reader::open(&path)
            .unwrap()
            .payment_requests(31337, None)
            .unwrap();
        let status: Vec<&str> = rows.iter().map(|r| r.status.as_str()).collect();
        assert_eq!(status, ["cancelled", "cancelled", "paid"]);
        assert!(rows.iter().all(|r| r.settled_at.is_some()));
        // The schema refuses any other status.
        let third = w.add_payment_request(&new).unwrap();
        assert!(w.settle_payment_request(31337, third, "lost").is_err());
    }

    #[test]
    fn a_v3_history_migrates_to_v4() {
        let path = temp_path("v3");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        {
            let conn = Connection::open(&path).unwrap();
            migrate(&conn).unwrap();
            conn.execute(
                "INSERT INTO transactions (tx_id, run_id, chain_id, network_name, status,
                   payer_wallet_name, payer_address, payee_address, asset_type, amount_atomic,
                   occurred_at, created_at, tx_hash)
                 VALUES ('old', 'r', 1, 'anvil', 'sent', 'savings', '0x1', '0x2', 'native', '5',
                   1, 1, '0xold')",
                [],
            )
            .unwrap();
            assert_eq!(schema_version(&conn).unwrap(), 3);
        }
        let mut w = Writer::open(&path).unwrap();
        assert_eq!(schema_version(&w.conn).unwrap(), SCHEMA_VERSION);
        let (cycle, due): (Option<i64>, Option<i64>) = w
            .conn
            .query_row(
                "SELECT cycle, due_at FROM transactions WHERE tx_id = 'old'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((cycle, due), (None, None));
        w.add_mandate(&mandate(1)).unwrap();
        drop(w);
        // Opening again is a no-op, and a reader sees both.
        Writer::open(&path).unwrap();
        let r = Reader::open(&path).unwrap();
        assert_eq!(r.mandates(31337, None).unwrap().len(), 1);
        let old = r.by_hash("0xold").unwrap().unwrap();
        assert_eq!((old.mandate, old.cycle), (None, None));
    }

    #[test]
    fn a_cycle_is_logged_once() {
        let path = temp_path("cycle");
        let mut w = Writer::open(&path).unwrap();
        let m = mandate(3);
        w.add_mandate(&m).unwrap();
        let a = w.record_cycle(&cycle(&m, 0, "0xc1")).unwrap();
        // The scan reading the same log again, even with another id, adds nothing.
        assert_eq!(w.record_cycle(&cycle(&m, 0, "0xc1")).unwrap(), a);
        let b = w.record_cycle(&cycle(&m, 1, "0xc2")).unwrap();
        let c = w.record_cycle(&cycle(&m, 2, "0xc2")).unwrap();
        let mut other = m.clone();
        other.mandate_id = 4;
        w.add_mandate(&other).unwrap();
        w.record_cycle(&cycle(&other, 0, "0xc2")).unwrap();
        let count: i64 = w
            .conn
            .query_row("SELECT COUNT(*) FROM transactions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 4);
        assert!(w.pending(31337, 0).unwrap().is_empty());

        let r = Reader::open(&path).unwrap();
        let row = r.by_hash("0xc1").unwrap().unwrap();
        assert_eq!(row.tx_id, a);
        assert_eq!(row.status, "sent");
        assert_eq!(row.mandate.as_deref(), Some("alice #3"));
        assert_eq!(row.cycle.as_deref(), Some("1/12"));
        assert_eq!(row.amount_atomic, "100");
        assert_eq!(row.gas_cost_wei, None);
        assert_eq!(row.occurred_at, 1_728_000_123);
        let (decision, due, nonce): (String, i64, Option<i64>) = w
            .conn
            .query_row(
                "SELECT approval_decision, due_at, nonce FROM transactions WHERE tx_id = ?1",
                params![b],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (decision.as_str(), due, nonce),
            ("auto", 20_007 * 86_400, None)
        );
        // Two cycles collected in one transaction share its hash.
        let both = r
            .query(&Filter {
                tx_hash: Some("0xc2".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(both.len(), 3);
        assert!(both.iter().any(|t| t.tx_id == c));
    }

    #[test]
    fn mandate_events_record_the_lifecycle() {
        let path = temp_path("events");
        let mut w = Writer::open(&path).unwrap();
        let m = mandate(1);
        w.add_mandate(&m).unwrap();
        // Adding it again (the scan finding it) keeps the approved row.
        w.add_mandate(&MandateRow {
            approver: None,
            ..m.clone()
        })
        .unwrap();
        let key = (31337, m.payer_address.as_str());
        let ev = |w: &mut Writer, kind: &str, hash: &str| {
            w.mandate_event(
                key,
                1,
                kind,
                hash,
                Some(U256::from(7u64)),
                Some("tester"),
                5,
            )
            .unwrap()
        };
        let status = |w: &Writer| w.mandates(31337, None).unwrap()[0].status.clone();
        assert!(ev(&mut w, "created", "0xa"));
        assert!(!ev(&mut w, "created", "0xa"));
        assert!(ev(&mut w, "paused", "0xb"));
        assert_eq!(status(&w), "paused");
        assert!(ev(&mut w, "resumed", "0xc"));
        assert_eq!(status(&w), "active");
        assert!(ev(&mut w, "cancelled", "0xd"));
        assert!(ev(&mut w, "revoked", "0xe"));
        assert_eq!(status(&w), "revoked");
        // Nothing revives a cancelled or revoked mandate.
        assert!(ev(&mut w, "resumed", "0xf"));
        assert_eq!(status(&w), "revoked");
        assert!(
            w.mandate_event(key, 1, "deleted", "0x1", None, None, 5)
                .is_err()
        );
        assert_eq!(
            w.mandates(31337, None).unwrap()[0].approver.as_deref(),
            Some("tester")
        );
        let n: i64 = w
            .conn
            .query_row("SELECT COUNT(*) FROM mandate_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 6);
    }

    /// D140: a retiring payee with a short mandate waits for its last payment; one with more
    /// than `RETIRE_WAIT_CYCLES` left retires after one more and its mandate is due a cancel,
    /// dropped once the mandate is cancelled.
    #[test]
    fn retiring_payees_wait_for_their_mandates() {
        use crate::daemon::{retiring_mandates, settle_retiring};
        use crate::store::{Data, Payee, Retiring};
        let path = temp_path("retiring");
        let mut w = Writer::open(&path).unwrap();
        let (alice, bob) = (Address::repeat_byte(0xa), Address::repeat_byte(0xb));
        let long = mandate(1);
        let mut short = mandate(2);
        short.payee_address = format!("{bob:#x}");
        short.payee_name = Some("bob".into());
        short.count = 3;
        w.add_mandate(&long).unwrap();
        w.add_mandate(&short).unwrap();
        let mut d = Data::default();
        for (name, address) in [("alice", alice), ("bob", bob)] {
            let live = retiring_mandates(&w, 31337, address).unwrap();
            assert_eq!(live.len(), 1);
            d.payees.push(Payee {
                name: name.into(),
                address,
                tx_cap_wei: None,
                weekly_cap_wei: None,
                ens: None,
                token_caps: Default::default(),
                retiring: Some(Retiring {
                    since: 1,
                    mandates: live,
                }),
            });
        }
        assert!(
            d.payees[0].retiring.as_ref().unwrap().mandates[0].stop,
            "12 left"
        );
        assert!(
            !d.payees[1].retiring.as_ref().unwrap().mandates[0].stop,
            "3 left"
        );
        assert!(!settle_retiring(&mut d, &w, 5).unwrap(), "nothing paid yet");

        // One more payment on the long mandate: alice retires, its mandate is due a cancel.
        w.record_cycle(&cycle(&long, 0, "0xc1")).unwrap();
        assert!(settle_retiring(&mut d, &w, 5).unwrap());
        assert_eq!(d.retired_by_address(alice).unwrap().retired_at, 5);
        assert!(d.payee_by_name("alice").is_none());
        assert_eq!((d.cancel_due.len(), d.cancel_due[0].id), (1, 1));
        // Bob waits for all three.
        w.record_cycle(&cycle(&short, 0, "0xd1")).unwrap();
        w.record_cycle(&cycle(&short, 1, "0xd2")).unwrap();
        assert!(!settle_retiring(&mut d, &w, 6).unwrap());
        assert!(d.payee_by_name("bob").is_some());
        w.record_cycle(&cycle(&short, 2, "0xd3")).unwrap();
        assert!(settle_retiring(&mut d, &w, 7).unwrap());
        assert!(d.payee_by_name("bob").is_none());
        assert_eq!(d.cancel_due.len(), 1, "bob's mandate ended on its own");
        // Once alice's mandate is cancelled, nothing is due.
        w.conn
            .execute(
                "UPDATE mandates SET status = 'cancelled' WHERE mandate_id = 1",
                [],
            )
            .unwrap();
        assert!(settle_retiring(&mut d, &w, 8).unwrap());
        assert!(d.cancel_due.is_empty());
        // A payee with no live mandate retires at once: nothing to wait for.
        assert!(retiring_mandates(&w, 31337, alice).unwrap().is_empty());
    }

    /// D141: three strikes in ten minutes flag the session for 24 hours; older strikes are
    /// forgotten; a flag is set once and cleared by `unflag`.
    #[test]
    fn guard_strikes_flag_the_session_for_a_day() {
        use crate::daemon::guard::{FLAG_SECS, WINDOW, flagged, strike, unflag};
        let path = temp_path("guard");
        let mut w = Writer::open(&path).unwrap();
        let t0 = 1_700_000_000;
        assert!(!strike(&mut w, t0).unwrap());
        assert!(!strike(&mut w, t0 + 60).unwrap());
        // The first has expired: still two.
        assert!(!strike(&mut w, t0 + WINDOW + 1).unwrap());
        assert!(!flagged(&path, t0 + WINDOW + 1));
        assert!(strike(&mut w, t0 + WINDOW + 2).unwrap());
        assert!(!strike(&mut w, t0 + WINDOW + 3).unwrap(), "flags once");
        assert!(flagged(&path, t0 + WINDOW + 3));
        assert!(flagged(&path, t0 + WINDOW + 2 + FLAG_SECS - 1));
        assert!(
            !flagged(&path, t0 + WINDOW + 2 + FLAG_SECS),
            "a day later it is gone"
        );
        unflag(&mut w).unwrap();
        assert!(!flagged(&path, t0 + WINDOW + 4));
    }

    #[test]
    fn reserved_cycles_reduce_weekly_headroom() {
        let path = temp_path("reserved");
        let mut w = Writer::open(&path).unwrap();
        let alice = Address::repeat_byte(0xa);
        let day = 86_400i64;
        // Weekly from day 20000, 12 cycles of 100 wei: cycle n is due on day 20000 + 7n.
        let m = mandate(1);
        w.add_mandate(&m).unwrap();
        let at = |d: i64| (d * day + 3600) as u64;
        // Before the start, only cycle 0 (6 days out) is within a week.
        assert_eq!(
            w.reserved(31337, alice, at(19_994)).unwrap(),
            U256::from(100u64)
        );
        assert_eq!(w.reserved(31337, alice, at(19_990)).unwrap(), U256::ZERO);
        // Day 20010: cycle 1 (3 days ago) and cycle 2 (in 4 days).
        assert_eq!(
            w.reserved(31337, alice, at(20_010)).unwrap(),
            U256::from(200u64)
        );
        // Collecting cycle 1 moves it to the ledger: it stops being reserved.
        w.record_cycle(&cycle(&m, 1, "0xc1")).unwrap();
        assert_eq!(
            w.reserved(31337, alice, at(20_010)).unwrap(),
            U256::from(100u64)
        );
        // Another payee, and a cancelled mandate, reserve nothing for alice.
        assert_eq!(
            w.reserved(31337, Address::repeat_byte(0xb), at(20_010))
                .unwrap(),
            U256::ZERO
        );
        w.mandate_event(
            (31337, &m.payer_address),
            1,
            "cancelled",
            "0xd",
            None,
            None,
            1,
        )
        .unwrap();
        assert_eq!(w.reserved(31337, alice, at(20_010)).unwrap(), U256::ZERO);
        // After the last cycle nothing is left.
        let mut m2 = mandate(2);
        m2.count = 2;
        w.add_mandate(&m2).unwrap();
        assert_eq!(w.reserved(31337, alice, at(20_030)).unwrap(), U256::ZERO);
        assert_eq!(
            // Mandate 2's cycle 1 (day 20007); its cycle 0 is eight days old.
            Reader::open(&path)
                .unwrap()
                .reserved(31337, alice, at(20_008))
                .unwrap(),
            U256::from(100u64)
        );
    }
    #[test]
    fn receipts_node_errors_and_responses_are_kept() {
        let path = temp_path("v7-logs");
        let mut w = Writer::open(&path).unwrap();
        let tags = vec![DEFAULT_TAG.to_string()];
        let id = w.reserve(&tx(&tags, U256::from(3u64))).unwrap();
        let hash = format!("0x{}", "d".repeat(64));
        let raw = format!(r#"{{"transactionHash":"{hash}","status":"0x1","blockNumber":"0x7"}}"#);
        let receipt = Receipt {
            tx_hash: hash.clone(),
            block: 7,
            gas_used: 21_000,
            gas_price_wei: None,
            success: true,
            raw: Some(raw.clone()),
        };
        w.settle(&id, &receipt, None, None).unwrap();

        // A refused speed-up of the same payment is found through its first hash.
        let bumped = format!("0x{}", "e".repeat(64));
        w.add_broadcast(&hash, &hash, "original", "0x01").unwrap();
        w.add_broadcast(&hash, &bumped, "speed_up", "0x02").unwrap();
        let long = "x".repeat(MAX_LOGGED_MESSAGE + 100);
        w.node_error(11_155_111, Some(&bumped), None, "speed_up", &long)
            .unwrap();
        w.node_error(
            11_155_111,
            None,
            Some("run-test"),
            "payment",
            "nonce too low",
        )
        .unwrap();

        let runs = vec!["run-test".to_string()];
        let base = NewResponse {
            re: "c2",
            kind: "submit",
            run_ids: &runs,
            peer: Some("tester"),
            ok: true,
            code: "ok",
            message: "sent 1 payment(s)",
            data: &serde_json::json!({"txs": []}),
        };
        w.add_response(&base).unwrap();
        let big = serde_json::json!({"blob": "y".repeat(MAX_LOGGED_DATA)});
        w.add_response(&NewResponse {
            re: "c3",
            ok: false,
            code: "refused",
            message: "no",
            data: &big,
            ..base
        })
        .unwrap();

        let r = Reader::open(&path).unwrap();
        assert_eq!(
            r.receipt_json(&hash).unwrap().as_deref(),
            Some(raw.as_str())
        );
        assert_eq!(r.receipt_json(&bumped).unwrap(), None);
        let errors = r.node_errors(&hash).unwrap();
        assert_eq!(errors.len(), 1, "only the errors of this payment's hashes");
        assert_eq!(errors[0].stage, "speed_up");
        assert_eq!(errors[0].message.len(), MAX_LOGGED_MESSAGE, "bounded");
        assert!(errors[0].at_utc.contains('-'));

        let responses = r.responses(0).unwrap();
        assert_eq!(responses.len(), 2);
        assert_eq!(
            (
                responses[0].re.as_str(),
                responses[0].code.as_str(),
                responses[0].truncated
            ),
            ("c3", "refused", true),
            "newest first; an oversized data is dropped, not cut"
        );
        assert_eq!(responses[1].run_ids, runs);
        assert!(responses[1].ok && !responses[1].truncated);
        let kept: Option<String> = r
            .conn
            .query_row("SELECT data FROM responses WHERE re = 'c3'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(kept, None);
    }

    /// Both v10 histories reach v11: MVP's (`chain_transfers`, no `payment_requests.asset`)
    /// and `MVP-StableCoins_and_otherTokens`'s from before it merged MVP (the reverse).
    // regression: D188
    #[test]
    fn either_v10_history_reaches_v11() {
        for (name, change) in [
            ("v10-mvp", "ALTER TABLE payment_requests DROP COLUMN asset;"),
            (
                "v10-stablecoins",
                "DROP VIEW all_transfers; DROP TABLE chain_transfers;",
            ),
        ] {
            let path = temp_path(name);
            drop(Writer::open(&path).unwrap());
            {
                let c = Connection::open(&path).unwrap();
                c.execute_batch(&format!("{change} PRAGMA user_version = 10;"))
                    .unwrap();
            }
            let w = Writer::open(&path).unwrap();
            assert_eq!(schema_version(&w.conn).unwrap(), SCHEMA_VERSION, "{name}");
            assert!(has_table(&w.conn, "chain_transfers").unwrap(), "{name}");
            assert!(
                has_column(&w.conn, "payment_requests", "asset").unwrap(),
                "{name}"
            );
            drop(w);
            Reader::open(&path).unwrap();
        }
    }

    #[test]
    fn a_v7_history_gains_the_v8_and_v9_tables() {
        let path = temp_path("v7-to-v9");
        drop(Writer::open(&path).unwrap());
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "DROP TABLE receipts; DROP TABLE node_errors; DROP TABLE responses;
                 DROP TABLE request_meta_derived; ALTER TABLE mandates DROP COLUMN align_days;
                 ALTER TABLE payment_requests DROP COLUMN asset;
                 PRAGMA user_version = 7;",
            )
            .unwrap();
        }
        let w = Writer::open(&path).unwrap();
        assert_eq!(schema_version(&w.conn).unwrap(), SCHEMA_VERSION);
        drop(w);
        assert!(
            Reader::open(&path)
                .unwrap()
                .responses(5)
                .unwrap()
                .is_empty()
        );
    }
}
