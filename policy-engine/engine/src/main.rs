//! Shared wiring. Owned by neither branch: agree changes before editing.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use policy_engine::types::Request;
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
    /// Check, approve and send the payments in a pipeline output file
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
    let req = match input::load(file)? {
        Request::Pay(r) => r,
        Request::Recurring(_) => {
            bail!(
                "recurring payments run with `policy-engine batch plan|setup|run <file>`; nothing was sent"
            )
        }
    };
    // Holds an exclusive lock until dropped, so two runs can't share a weekly allowance.
    let mut store = store::Store::open(store_path)?;
    let mut txs = resolve::resolve(&req, &mut store, net.chain_id)?;

    // Every over-cap payment is shown before the one password prompt that covers them all.
    let mut over = Vec::new();
    for (i, tx) in txs.iter().enumerate() {
        if !policy::allows(tx, false)? {
            let breaches = caps::breaches(tx);
            if breaches.is_empty() {
                bail!("policy denied the payment to {}", tx.payee_address);
            }
            prompt::over_cap_warning(tx, &breaches);
            over.push((i, breaches));
        }
    }
    if !over.is_empty() {
        if !password::authorize_override(&store)? {
            return cancelled();
        }
        for (i, breaches) in over {
            if !policy::allows(&txs[i], true)? {
                bail!(
                    "policy denied the payment to {} even with the password",
                    txs[i].payee_address
                );
            }
            txs[i].cap_breaches = breaches;
        }
    }

    let pres = cast::preflight_all(&txs, &net)?;
    println!("{}", approval::render_all(&txs, &pres, &net));
    if !approval::confirm(txs.len())? {
        return cancelled();
    }

    // One at a time, in file order. The first failure stops the run: later payments are not
    // sent, and the ones already sent stay sent (I10).
    let n = txs.len();
    for (i, (tx, pre)) in txs.iter().zip(&pres).enumerate() {
        // Write-ahead: recorded as pending before broadcast, so a crash over-counts, never under-counts.
        let entry = store.reserve(tx, net.chain_id)?;
        let receipt = cast::send(tx, pre, &net);
        if let Ok(r) = &receipt {
            store.settle(entry, r)?;
        } // On Err the outcome is unknown: the entry stays pending and keeps counting.
        let sent = receipt.and_then(|r| {
            if !r.success {
                bail!(
                    "transaction {} was mined in block {} but reverted",
                    r.tx_hash,
                    r.block
                );
            }
            Ok(r)
        });
        let label = if n == 1 {
            String::new()
        } else {
            format!(" payment {} of {n}", i + 1)
        };
        match sent {
            Ok(r) => println!(
                "Sent{label}. Tx {} in block {} (gas used {}).",
                r.tx_hash, r.block, r.gas_used
            ),
            Err(e) => {
                if i + 1 < n {
                    eprintln!("Stopped: {} later payment(s) were not sent.", n - i - 1);
                }
                return Err(e.context(format!("sending{label}")));
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
