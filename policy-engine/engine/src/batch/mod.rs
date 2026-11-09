//! f020202. Recurring payments: decide whether, when and which to batch, then batch and send.
//!
//! - `mandate`: the pipeline's `recurring` request as mandates, and their schedule.
//! - `profile`, `calibrate`: gas measured from receipts on an anvil fork of the target chain.
//! - `plan`: the pure decider (break-even, limits, edge cases).
//! - `explain`: the plan report and the plain-language choice of batching method.
//! - `abi`, `chain`, `state`: bytecode and calldata, `cast` calls, `batch.json`.
//! - `run`: the commands.

pub mod abi;
pub mod calibrate;
pub mod chain;
pub mod explain;
pub mod mandate;
pub mod plan;
pub mod profile;
pub mod run;
pub mod state;

use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::{Args, Subcommand};

#[derive(Args)]
pub struct PlanArgs {
    /// Pipeline output with intent "recurring"
    pub file: PathBuf,
    #[arg(long, default_value = "sepolia")]
    pub network: String,
    /// Pay a payment up to this many days early so it joins an earlier one's batch (never late)
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..=31))]
    pub align_days: u32,
    /// Largest share of a block, in percent, one batch may use
    #[arg(long, default_value_t = run::DEFAULT_BLOCK_SHARE_PCT, value_parser = clap::value_parser!(u64).range(1..=100))]
    pub block_share: u64,
    /// Measure gas again even if a recent profile exists
    #[arg(long)]
    pub recalibrate: bool,
    /// `run` only: pay just the latest overdue cycle of each mandate; skip (never pay) the earlier ones
    #[arg(long)]
    pub skip_missed: bool,
}

impl PlanArgs {
    fn options(&self) -> run::Options {
        run::Options {
            align_days: self.align_days,
            block_share_pct: self.block_share,
            recalibrate: self.recalibrate,
            skip_missed: self.skip_missed,
        }
    }
}

#[derive(Subcommand)]
pub enum BatchCmd {
    /// Decide whether batching these mandates saves gas. Sends nothing.
    Plan(PlanArgs),
    /// Choose and set up batching (BatchPayer contract or EIP-7702 delegation)
    Setup(PlanArgs),
    /// Pay every cycle due today, batched as planned, after one approval screen
    Run(PlanArgs),
    /// Stop batching: remove the EIP-7702 delegation, or stop using the BatchPayer
    Revoke {
        file: PathBuf,
        #[arg(long, default_value = "sepolia")]
        network: String,
    },
    /// Resolve cycles whose outcome is unknown after a failed send
    ClearPending {
        file: PathBuf,
        /// Mandate id
        mandate: String,
        #[arg(long, default_value = "sepolia")]
        network: String,
        /// Transaction hash to check, if you know it
        #[arg(long)]
        tx: Option<String>,
    },
    /// Leave a mandate out of every plan and run until it is resumed
    Pause {
        file: PathBuf,
        /// Mandate id
        mandate: String,
        #[arg(long, default_value = "sepolia")]
        network: String,
    },
    /// Resume a paused mandate; cycles missed while paused are skipped unless --pay-missed
    Resume {
        file: PathBuf,
        /// Mandate id
        mandate: String,
        #[arg(long, default_value = "sepolia")]
        network: String,
        /// Pay the missed cycles at the next run instead of skipping them
        #[arg(long)]
        pay_missed: bool,
    },
    /// Measure gas costs on a local anvil fork of the network and save them
    Calibrate {
        #[arg(long, default_value = "sepolia")]
        network: String,
    },
}

pub fn batch(cmd: BatchCmd, store: &Path) -> Result<()> {
    match cmd {
        BatchCmd::Plan(a) => run::plan_cmd(&a.file, &a.network, store, &a.options()),
        BatchCmd::Setup(a) => run::setup_cmd(&a.file, &a.network, store, &a.options()),
        BatchCmd::Run(a) => run::run_cmd(&a.file, &a.network, store, &a.options()),
        BatchCmd::Revoke { file, network } => run::revoke_cmd(&file, &network, store),
        BatchCmd::ClearPending {
            file,
            mandate,
            network,
            tx,
        } => run::clear_pending_cmd(&file, &mandate, &network, store, tx.as_deref()),
        BatchCmd::Pause {
            file,
            mandate,
            network,
        } => run::pause_cmd(&file, &mandate, &network, store),
        BatchCmd::Resume {
            file,
            mandate,
            network,
            pay_missed,
        } => run::resume_cmd(&file, &mandate, &network, store, pay_missed),
        BatchCmd::Calibrate { network } => run::calibrate_cmd(&network, store),
    }
}
