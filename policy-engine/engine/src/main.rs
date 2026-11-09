//! Shared wiring. Owned by neither branch: agree changes before editing.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use policy_engine::{
    admin, approval, caps, cast, input, log, password, policy, prompt, resolve, storage, store,
};

#[derive(Parser)]
#[command(
    name = "policy-engine",
    about = "Policy checks and approval for wallet transactions"
)]
struct Cli {
    /// Config file (default: $XDG_CONFIG_HOME/policy-engine/store.json)
    #[arg(long, global = true)]
    store: Option<PathBuf>,

    /// Transaction history database (default: $XDG_STATE_HOME/policy-engine/policy-engine.db)
    #[arg(long, global = true)]
    db: Option<PathBuf>,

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
        /// Tag chosen by the user before the payment. Repeatable.
        #[arg(long = "tag")]
        tag: Vec<String>,
    },
    /// Show local transaction history (read-only)
    Log(log::LogArgs),
    /// Resolve pending history rows against the chain
    Reconcile {
        #[arg(long, default_value = "sepolia")]
        network: String,
        /// Only rows older than this many seconds, so an in-flight send is left alone.
        #[arg(long, default_value_t = 120)]
        older_than: u64,
        /// Accept a reverted receipt, which stops it counting toward the weekly cap.
        /// Needs the policy password.
        #[arg(long)]
        accept_reverted: bool,
    },
    /// Manage the tags a payment can carry
    #[command(subcommand)]
    Tag(admin::TagCmd),
    /// Manage your wallets (payer list)
    #[command(subcommand)]
    Payer(admin::PayerCmd),
    /// Manage saved payees and their caps
    #[command(subcommand)]
    Payee(admin::PayeeCmd),
    /// Set or change the policy password
    #[command(subcommand)]
    Password(admin::PasswordCmd),
}

fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    let store_path = match cli.store {
        Some(p) => p,
        None => store::default_path()?,
    };
    let db_path = match cli.db {
        Some(p) => p,
        None => storage::default_path()?,
    };
    match cli.cmd {
        Cmd::Run { file, network, tag } => run(&file, &network, &store_path, &db_path, &tag),
        Cmd::Log(args) => log::run(args, &db_path).map(|_| ExitCode::SUCCESS),
        Cmd::Reconcile {
            network,
            older_than,
            accept_reverted,
        } => log::reconcile(&db_path, &store_path, &network, older_than, accept_reverted)
            .map(|_| ExitCode::SUCCESS),
        Cmd::Tag(c) => admin::tag(c, &db_path).map(|_| ExitCode::SUCCESS),
        Cmd::Payer(c) => admin::payer(c, &store_path).map(|_| ExitCode::SUCCESS),
        Cmd::Payee(c) => admin::payee(c, &store_path).map(|_| ExitCode::SUCCESS),
        Cmd::Password(c) => admin::password(c, &store_path).map(|_| ExitCode::SUCCESS),
    }
}

fn cancelled() -> Result<ExitCode> {
    println!("Cancelled. Nothing was sent.");
    Ok(ExitCode::from(1))
}

/// Resolves the tags the user picked before the payment. An unknown tag is offered for
/// creation at a terminal; a script must add it first with `tag add`.
fn select_tags(history: &mut storage::Writer, names: &[String]) -> Result<Vec<String>> {
    let mut out = Vec::new();
    if names.is_empty() {
        out.push(storage::DEFAULT_TAG.to_string());
    }
    for name in names {
        let tag = input::name(name).with_context(|| format!("tag {name:?}"))?;
        if !history.tag_exists(&tag)? {
            if !prompt::confirm_new_tag(&tag)? {
                bail!("tag \"{tag}\" is not saved; nothing was sent");
            }
            history.add_tag(&tag)?;
        }
        out.push(tag);
    }
    out.sort();
    out.dedup();
    Ok(out)
}

fn run(
    file: &Path,
    network: &str,
    store_path: &Path,
    db_path: &Path,
    tag_names: &[String],
) -> Result<ExitCode> {
    let net = cast::network(network)?;
    let req = input::load(file)?;
    // Holds an exclusive lock on the config file until dropped. History has its own file.
    let mut store = store::Store::open(store_path)?;
    let mut history = storage::Writer::open(db_path)?;
    // One-time move of the old JSON ledger, so the weekly cap is not reset on upgrade.
    history.import_legacy(&store.data.ledger)?;

    let mut tx = resolve::resolve(&req, &mut store, net.chain_id)?;
    // The weekly cap now comes from SQLite, not `store.json`.
    tx.week_total_wei = history
        .week_total_wei(tx.payee_address, net.chain_id, store::now())?
        .saturating_add(tx.amount_wei);

    // Tags are chosen before anything is signed. An unknown tag never reaches the database.
    let tags = select_tags(&mut history, tag_names)?;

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
    println!("{}", approval::render(&tx, &pre, &net, &tags));
    if !approval::confirm()? {
        return cancelled();
    }

    let run_id = storage::run_id();
    let input_filename = file.file_name().map(|s| s.to_string_lossy().into_owned());
    let input_filetype = file
        .extension()
        .map(|s| s.to_string_lossy().into_owned())
        .or_else(|| Some("json".to_string()));
    let approver = std::env::var("USER").ok();
    let payee_name_source = match (&tx.payee_name, tx.payee_known) {
        (Some(_), true) => Some("saved_payee"),
        (Some(_), false) => Some("user_typed"),
        (None, _) => None,
    };
    let week_total_before = tx.week_total_wei.saturating_sub(tx.amount_wei);

    // Write-ahead: recorded as pending before broadcast, so a crash over-counts, never
    // under-counts the weekly cap.
    let entry = history.reserve(&storage::NewTx {
        run_id: &run_id,
        input_filename: input_filename.as_deref(),
        input_filetype: input_filetype.as_deref(),
        chain_id: net.chain_id,
        network_name: net.name,
        payer_wallet_name: &tx.payer_name,
        payer_address: tx.payer_address,
        payee_address: tx.payee_address,
        payee_name: tx.payee_name.as_deref(),
        payee_name_source,
        counterparty_type: None,
        memo: None,
        amount_wei: tx.amount_wei,
        amount_gwei: caps::amount_gwei(tx.amount_wei).ok(),
        occurred_at: store::now(),
        overridden: !tx.cap_breaches.is_empty(),
        breaches: &tx.cap_breaches,
        tx_cap_wei: tx.tx_cap_wei,
        weekly_cap_wei: tx.weekly_cap_wei,
        week_total_before_wei: week_total_before,
        policy_version: storage::POLICY_VERSION,
        approver: approver.as_deref(),
        tags: &tags,
    })?;

    let receipt = cast::send(&tx, &pre, &net);
    if let Ok(r) = &receipt {
        // The money moved. A history failure must not turn a sent payment into an error;
        // the row stays pending, which over-counts the cap, never under-counts it.
        if let Err(e) = history.settle(&entry, r, Some(pre.gas_units), Some(pre.gas_price_wei)) {
            eprintln!(
                "Warning: transaction {} was sent, but saving its receipt failed: {e}",
                r.tx_hash
            );
        }
    } // On Err the outcome is unknown: the row stays pending and keeps counting.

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
