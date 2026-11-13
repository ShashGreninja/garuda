//! Module owners: f010201 = policy core, f010202 = execution + approval,
//! f030201 = local transaction history + tags.
//! This file and `main.rs` are shared; agree changes before editing.

pub mod types;

// f010201
pub mod admin;
pub mod caps;
pub mod input;
pub mod password;
pub mod policy;
pub mod prompt;
pub mod resolve;
pub mod store;

// f010202
pub mod approval;
pub mod cast;

// f020202 (recurring payments: batch decision and batch send)
pub mod batch;

// f020203 (one-off pay runs with several payees: modes A, B, B.1, B.2)
pub mod multi;

// f030201
pub mod log;
pub mod storage;

// f03_engine_refactor (the daemon behind engine.sock, queries and config proposals, D69-D72)
pub mod config;
pub mod daemon;
pub mod query;

// policy-engine-daemon-intents-remaining (tokens and their Uniswap prices, D101)
pub mod tokens;
