//! f020203. One-off `pay` runs with several payees: batched or not, as the user chose.
//!
//! - `settings`: the saved mode (A, B, B.1, B.2) and each wallet's batching method.
//! - `plan`: the pure decider (chunks, separate transactions, gas against mode A).
//! - `send`: broadcast with explicit nonces, then watch: stuck, speed up, cancel, outcomes.
//! - `screen`: the approval screen (mode reminder, chunks, payments) and the report.
//! - `flow`: `run` (called by `policy-engine run` for more than one payment) and `settings`.

pub mod flow;
pub mod plan;
pub mod screen;
pub mod send;
pub mod settings;

pub use flow::{run, settings_cmd};
