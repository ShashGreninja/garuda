//! development. Recurring payments: decide whether, when and which to batch, then batch and send.
//!
//! - `mandate`: the pipeline's `recurring` request as mandates, and their schedule.
//! - `profile`, `calibrate`: gas measured from receipts on an anvil fork of the target chain.
//! - `plan`: the pure decider (break-even, limits, edge cases).
//! - `abi`, `chain`, `state`: bytecode and calldata, `cast` calls, `batch.json`.
//! - `run`: fees, cast receipts and cycle facts the daemon's batch and recurring paths share.

pub mod abi;
pub mod calibrate;
pub mod chain;
pub mod mandate;
pub mod plan;
pub mod profile;
pub mod run;
pub mod state;
