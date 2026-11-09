//! Shared wiring. Owned by neither branch: agree changes before editing.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use policy_engine::types::{Network, PayRequest, Request};
use policy_engine::{
    admin, approval, batch, caps, cast, input, multi, password, policy, prompt, resolve, spool,
    store,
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
    /// Spool folder the pipeline submits to (default: $HOME/spool)
    #[arg(long, global = true)]
    spool: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Claim the oldest request the pipeline submitted to the spool, then check, approve and send it
    Next {
        #[arg(long, default_value = "sepolia")]
        network: String,
    },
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
    /// Settle payments left pending by a failed send, so they stop counting toward weekly caps
    ClearPending {
        #[arg(long, default_value = "sepolia")]
        network: String,
    },
    /// Batching mode for payments to several payees (A, B, B.1, B.2) and each wallet's method
    Settings,
}

fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    let store_path = match cli.store {
        Some(p) => p,
        None => store::default_path()?,
    };
    match cli.cmd {
        Cmd::Next { network } => {
            let spool = match cli.spool {
                Some(p) => p,
                None => spool::default_dir()?,
            };
            next(&spool, &network, &store_path)
        }
        Cmd::Run { file, network } => run(&file, &network, &store_path),
        Cmd::Payer(c) => admin::payer(c, &store_path).map(|_| ExitCode::SUCCESS),
        Cmd::Payee(c) => admin::payee(c, &store_path).map(|_| ExitCode::SUCCESS),
        Cmd::Password(c) => admin::password(c, &store_path).map(|_| ExitCode::SUCCESS),
        Cmd::Batch(c) => batch::batch(c, &store_path).map(|_| ExitCode::SUCCESS),
        Cmd::ClearPending { network } => {
            admin::clear_pending(&network, &store_path).map(|_| ExitCode::SUCCESS)
        }
        Cmd::Settings => multi::settings_cmd(&store_path).map(|_| ExitCode::SUCCESS),
    }
}

fn cancelled() -> Result<ExitCode> {
    println!("Cancelled. Nothing was sent.");
    Ok(ExitCode::from(1))
}

/// The spool path (HANDOFF-PLAN.md): claim one request, run it like `run`, then file the
/// engine's copy under `done/` (something was signed) or `rejected/` (nothing was). A send
/// whose outcome is unknown leaves it in `processing/`, next to its pending ledger entries.
fn next(spool: &Path, network: &str, store_path: &Path) -> Result<ExitCode> {
    let net = cast::network(network)?;
    // Holds an exclusive lock until dropped: one claim and one run at a time.
    let mut store = store::Store::open(store_path)?;
    for p in spool::stuck(spool)? {
        eprintln!(
            "warning: {} is still in processing/ (a run crashed or a send is pending; see `clear-pending`)",
            p.display()
        );
    }
    let Some(c) = spool::claim(spool)? else {
        println!("Inbox empty.");
        return Ok(ExitCode::SUCCESS);
    };
    println!(
        "Claimed {} (sha256 {}); {} more waiting.",
        c.path.display(),
        c.sha256,
        c.left
    );
    let parsed = std::str::from_utf8(&c.bytes)
        .map_err(anyhow::Error::from)
        .and_then(input::parse);
    let req = match parsed {
        Ok(Request::Pay(r)) => r,
        Ok(Request::Recurring(_)) => {
            let to = spool::finish(&c.path, "done")?;
            println!(
                "Recurring payments are planned and sent with `batch`. Next: pe batch plan {}",
                to.display()
            );
            return Ok(ExitCode::SUCCESS);
        }
        Err(e) => {
            let to = spool::finish(&c.path, "rejected")?;
            return Err(e.context(format!("invalid request, moved to {}", to.display())));
        }
    };
    store.request = Some(c.sha256.clone());
    let before = store.data.ledger.len();
    let result = pay(&req, &net, &mut store, store_path);
    let reserved = &store.data.ledger[before..];
    let folder = if reserved.iter().any(|e| e.status == store::Status::Pending) {
        None
    } else if reserved.is_empty() {
        Some("rejected")
    } else {
        Some("done")
    };
    match folder {
        Some(f) => println!("Request filed in {}.", spool::finish(&c.path, f)?.display()),
        None => eprintln!(
            "Request left in {}: a payment's outcome is unknown.",
            c.path.display()
        ),
    }
    result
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
    pay(&req, &net, &mut store, store_path)
}

fn pay(
    req: &PayRequest,
    net: &Network,
    store: &mut store::Store,
    store_path: &Path,
) -> Result<ExitCode> {
    let mut txs = resolve::resolve(req, store, net.chain_id)?;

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
        if !password::authorize_override(store)? {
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

    // Several payments: the user's batching mode (A, B, B.1, B.2), one approval screen with
    // the mode reminder, then broadcast and watch (f020203, D46-D48).
    if txs.len() > 1 {
        return multi::run(txs, net, store, store_path);
    }

    // One payment is one transaction in every mode, so it keeps the original path.
    let tx = &txs[0];
    let pre = cast::preflight(tx, net)?;
    println!("{}", approval::render(tx, &pre, net));
    if !approval::confirm(1)? {
        return cancelled();
    }
    // Write-ahead: recorded as pending before broadcast, so a crash over-counts, never under-counts.
    let entry = store.reserve(tx, net.chain_id)?;
    let r = cast::send(tx, &pre, net)?; // On Err the entry stays pending and keeps counting.
    store.settle(entry, &r)?;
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
