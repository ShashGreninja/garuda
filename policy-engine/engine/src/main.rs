//! Shared wiring. Owned by neither branch: agree changes before editing.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use policy_engine::types::{Network, PayRequest, Request};
use policy_engine::{
    admin, approval, batch, caps, cast, config, input, log, multi, password, policy, prompt, query,
    resolve, spool, storage, store, winsol,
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
        /// Also mark a row reverted when its receipt says so. Needs the policy password.
        /// This changes the history only; the weekly cap counts `store.json` (D66).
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
    /// Read-only answers for the pipeline, as JSON (only while `pipeline allow` is on)
    #[command(subcommand)]
    Query(query::QueryCmd),
    /// Turn the pipeline's read access (`query`) on or off
    #[command(subcommand)]
    Pipeline(admin::PipelineCmd),
    /// Answer WinSol: review spool requests the extension names, approve and sign there, publish here
    Serve {
        #[arg(long, default_value = "sepolia")]
        network: String,
        /// Handle this one spool request id, then exit
        #[arg(long)]
        one: Option<String>,
    },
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
        Cmd::Next { network } => {
            let spool = match cli.spool {
                Some(p) => p,
                None => spool::default_dir()?,
            };
            next(&spool, &network, &store_path, &db_path)
        }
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
        Cmd::Batch(c) => batch::batch(c, &store_path).map(|_| ExitCode::SUCCESS),
        Cmd::ClearPending { network } => {
            admin::clear_pending(&network, &store_path).map(|_| ExitCode::SUCCESS)
        }
        Cmd::Settings => multi::settings_cmd(&store_path).map(|_| ExitCode::SUCCESS),
        Cmd::Query(c) => query::run(c, &store_path, &db_path).map(|_| ExitCode::SUCCESS),
        Cmd::Pipeline(c) => admin::pipeline(c, &store_path).map(|_| ExitCode::SUCCESS),
        Cmd::Serve { network, one } => {
            let spool = match cli.spool {
                Some(p) => p,
                None => spool::default_dir()?,
            };
            let net = cast::network(&network)?;
            winsol::serve(&net, &spool, &store_path, &db_path, one.as_deref())
        }
    }
}

fn cancelled() -> Result<ExitCode> {
    println!("Cancelled. Nothing was sent.");
    Ok(ExitCode::from(1))
}

/// Resolves the tags the user picked before the payment. An unknown tag is offered for
/// creation at a terminal; a script must add it first with `tag add`. Returns all the tags
/// and the new ones, which the caller saves only after the payment is approved.
fn select_tags(history: &storage::Writer, names: &[String]) -> Result<(Vec<String>, Vec<String>)> {
    let mut out = Vec::new();
    let mut new = Vec::new();
    if names.is_empty() {
        out.push(storage::DEFAULT_TAG.to_string());
    }
    for name in names {
        let tag = input::name(name).with_context(|| format!("tag {name:?}"))?;
        if !history.tag_exists(&tag)? {
            if !prompt::confirm_new_tag(&tag)? {
                bail!("tag \"{tag}\" is not saved; nothing was sent");
            }
            new.push(tag.clone());
        }
        out.push(tag);
    }
    out.sort();
    out.dedup();
    new.sort();
    new.dedup();
    Ok((out, new))
}

/// The spool path (HANDOFF-PLAN.md): claim one request, run it like `run`, then file the
/// engine's copy under `done/` (something was signed) or `rejected/` (nothing was). A send
/// whose outcome is unknown leaves it in `processing/`, next to its pending ledger entries.
fn next(spool: &Path, network: &str, store_path: &Path, db_path: &Path) -> Result<ExitCode> {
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
        Ok(Request::Config(r)) => {
            let applied = config::run(&r, &mut store, db_path);
            let folder = if matches!(applied, Ok(true)) {
                "done"
            } else {
                "rejected"
            };
            println!(
                "Request filed in {}.",
                spool::finish(&c.path, folder)?.display()
            );
            return applied.map(|ok| {
                if ok {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                }
            });
        }
        Err(e) => {
            let to = spool::finish(&c.path, "rejected")?;
            return Err(e.context(format!("invalid request, moved to {}", to.display())));
        }
    };
    store.request = Some(c.sha256.clone());
    let before = store.data.ledger.len();
    let result = pay(
        &req,
        &net,
        &mut store,
        store_path,
        db_path,
        &[],
        Some(&c.path),
    );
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

fn run(
    file: &Path,
    network: &str,
    store_path: &Path,
    db_path: &Path,
    tag_names: &[String],
) -> Result<ExitCode> {
    let net = cast::network(network)?;
    let req = match input::load(file)? {
        Request::Pay(r) => r,
        Request::Recurring(_) => {
            bail!(
                "recurring payments run with `policy-engine batch plan|setup|run <file>`; nothing was sent"
            )
        }
        Request::Config(r) => {
            let mut store = store::Store::open(store_path)?;
            let ok = config::run(&r, &mut store, db_path)?;
            return Ok(if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            });
        }
    };
    // Holds an exclusive lock until dropped, so two runs can't share a weekly allowance.
    let mut store = store::Store::open(store_path)?;
    pay(
        &req,
        &net,
        &mut store,
        store_path,
        db_path,
        tag_names,
        Some(file),
    )
}

fn pay(
    req: &PayRequest,
    net: &Network,
    store: &mut store::Store,
    store_path: &Path,
    db_path: &Path,
    tag_names: &[String],
    source: Option<&Path>,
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
    // History has its own file and its own lock, so it does not block the config store.
    let mut history = storage::Writer::open(db_path)?;
    // One-time move of the old JSON ledger, so `log` shows payments made before the upgrade.
    history.import_legacy(&store.data.ledger)?;
    // Tags are chosen before anything is signed. A new tag is saved only once approved.
    let (tags, new_tags) = select_tags(&history, tag_names)?;

    let pre = cast::preflight(tx, net)?;
    println!("{}", approval::render(tx, &pre, net, &tags));
    if !approval::confirm(1)? {
        return cancelled();
    }
    for tag in &new_tags {
        history.add_tag(tag)?;
    }

    let run_id = storage::run_id();
    let input_filename = source
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().into_owned());
    let input_filetype = source
        .and_then(|p| p.extension())
        .map(|s| s.to_string_lossy().into_owned())
        .or_else(|| Some("json".to_string()));
    // Under the `pe` wrapper USER is `policy-engine`; SUDO_USER is the human who approved.
    let approver = std::env::var("SUDO_USER")
        .or_else(|_| std::env::var("USER"))
        .ok();
    let payee_name_source = match (&tx.payee_name, tx.payee_known) {
        (Some(_), true) => Some("saved_payee"),
        (Some(_), false) => Some("user_typed"),
        (None, _) => None,
    };
    // `resolve` filled this from the config ledger; take the amount back out for "before".
    let week_total_before = tx.week_total_wei.saturating_sub(tx.amount_wei);

    // Write-ahead: recorded as pending before broadcast, so a crash leaves a pending row,
    // never a missing one. `reconcile` can settle it once it has a hash (D67).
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

    // The config ledger still holds the cap. On Err both entries stay pending and keep counting.
    let ledger_entry = store.reserve(tx, net.chain_id)?;
    let receipt = cast::send(tx, &pre, net);
    match &receipt {
        Ok(r) => {
            // The money moved. A history failure must not turn a sent payment into an
            // error; the history row stays pending and the cap is unaffected (D66).
            if let Err(e) = history.settle(&entry, r, Some(pre.gas_units), Some(pre.gas_price_wei))
            {
                eprintln!(
                    "Warning: transaction {} was sent, but saving its receipt failed: {e}",
                    r.tx_hash
                );
            }
            store.settle(ledger_entry, r)?;
        }
        // Broadcast, outcome untrusted: keep the hash so `reconcile` can check it (D67).
        Err(e) => {
            if let Some(u) = e.downcast_ref::<cast::Unconfirmed>()
                && let Err(h) = history.record_hash(&entry, &u.tx_hash)
            {
                eprintln!(
                    "Warning: could not save hash {} to the history: {h}",
                    u.tx_hash
                );
            }
        }
    }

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
