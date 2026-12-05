//! development. One-off `pay` runs with several payees: batched or not, as the user chose.
//!
//! - `settings`: the saved mode (A, B, B.1, B.2) and each wallet's batching method.
//! - `plan`: the pure decider (chunks, separate transactions, gas against mode A).
//! - `send`: broadcast with explicit nonces, then watch: stuck, speed up, cancel, outcomes.
//! - `flow`: chunk ids and costs the daemon's batch path shares.

pub mod flow;
pub mod plan;
pub mod send;
pub mod settings;
