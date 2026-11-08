//! Shared wiring. Owned by neither branch: agree changes before editing.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use policy_engine::{
    admin, approval, batch, caps, cast, input, password, policy, prompt, resolve, store,
};

#[derive(Parser)]
#[command(
    name = "policy-engine",
    about = "Policy checks and approval for wallet transactions"
)]
struct Cli {
    /// Store file (default: $XDG_CONFIG_HOME/policy-engine/store.json)
    #[arg(long, global = true)]
    store: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Check, approve and send the transaction described in an output.json
    Run {
        file: PathBuf,
        #[arg(long, default_value = "sepolia")]
        network: String,
    },
    /// Manage your wallets (payer list)
    #[command(subcommand)]
    Payer(admin::PayerCmd),
    /// Manage saved payees and their caps
    #[command(subcommand)]
    Payee(admin::PayeeCmd),
    /// Set or change the policy password
    #[command(subcommand)]
    Password(admin::PasswordCmd),
    /// Recurring payments: decide whether to batch them, then batch and send
    #[command(subcommand)]
    Batch(batch::BatchCmd),
}

fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    let store_path = match cli.store {
        Some(p) => p,
        None => store::default_path()?,
    };
    match cli.cmd {
        Cmd::Run { file, network } => run(&file, &network, &store_path),
        Cmd::Payer(c) => admin::payer(c, &store_path).map(|_| ExitCode::SUCCESS),
        Cmd::Payee(c) => admin::payee(c, &store_path).map(|_| ExitCode::SUCCESS),
        Cmd::Password(c) => admin::password(c, &store_path).map(|_| ExitCode::SUCCESS),
        Cmd::Batch(c) => batch::batch(c, &store_path).map(|_| ExitCode::SUCCESS),
    }
}

fn cancelled() -> Result<ExitCode> {
    println!("Cancelled. Nothing was sent.");
    Ok(ExitCode::from(1))
}

fn run(file: &Path, network: &str, store_path: &Path) -> Result<ExitCode> {
    let net = cast::network(network)?;
    let req = input::load(file)?;
    // Holds an exclusive lock until dropped, so two runs can't share a weekly allowance.
    let mut store = store::Store::open(store_path)?;
    let mut tx = resolve::resolve(&req, &mut store, net.chain_id)?;

    if !policy::allows(&tx, false)? {
        let breaches = caps::breaches(&tx);
        if breaches.is_empty() {
            bail!("policy denied this transaction");
        }
        prompt::over_cap_warning(&tx, &breaches);
        if !password::authorize_override(&store)? {
            return cancelled();
        }
        if !policy::allows(&tx, true)? {
            bail!("policy denied this transaction even with the password");
        }
        tx.cap_breaches = breaches;
    }

    let pre = cast::preflight(&tx, &net)?;
    println!("{}", approval::render(&tx, &pre, &net));
    if !approval::confirm()? {
        return cancelled();
    }

    // Write-ahead: recorded as pending before broadcast, so a crash over-counts, never under-counts.
    let entry = store.reserve(&tx, net.chain_id)?;
    let receipt = cast::send(&tx, &pre, &net);
    if let Ok(r) = &receipt {
        store.settle(entry, r)?;
    } // On Err the outcome is unknown: the entry stays pending and keeps counting.
    let r = receipt?;
    if !r.success {
        bail!(
            "transaction {} was mined in block {} but reverted",
            r.tx_hash,
            r.block
        );
    }
    println!(
        "Sent. Tx {} in block {} (gas used {}).",
        r.tx_hash, r.block, r.gas_used
    );
    Ok(ExitCode::SUCCESS)
}
