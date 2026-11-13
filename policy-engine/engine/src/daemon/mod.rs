//! f03_engine_refactor. `policy-engine daemon`: the engine as a long-running process behind
//! a Unix socket (D72). Clients (the wallet, later the pipeline) send JSON lines from
//! `engine-proto`; the daemon asks the user through them (approval card, policy password)
//! and is the only process that reads the store, the history or the keystores.
//!
//! Isolation: run as the `policy-engine` OS user (systemd), the socket is 0660 so only the
//! `pe-clients` group can connect, the process is not dumpable and writes no core files. A
//! signing key exists only while the approval card's keystore password is being used.

pub mod autopay;
pub mod batch;
pub mod conn;
pub mod eip7702;
pub mod pay;
pub mod recurring;
pub mod sign;
pub mod swap;
pub mod tags;
pub mod tries;
pub mod watch;

use std::collections::BTreeSet;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alloy_primitives::Address;
use anyhow::{Context, Result};
use engine_proto::{Admin, Answer, ConfigLine, FromEngine, Prompt, Step, ToEngine, VERSION};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::input::fmt_eth;
use crate::multi::settings::{self, Method, Mode, Settings};
use crate::store::{self, Payer, Status, Store};
use crate::types::{ConfigRequest, Network, PayeeRef, ReadRequest, Request};
use crate::{cast, config, input, password, query, storage, tokens};

use conn::{Conn, Outcome, Read, Stop, stop};

const PASSWORD_TRIES: u32 = 3;
const MIN_PASSWORD: usize = 8;
const MAX_STEPS: usize = 8;
/// A request whose `requested_at` is older than this is refused as `stale` (D91): a payload
/// held in a queue or replayed can't run long after the user asked.
const STALE_AFTER: u64 = 600;
/// How far ahead of the engine's clock `requested_at` may be (clock skew).
const FUTURE_SLACK: u64 = 60;
/// Intents answered without a card or the busy lock.
const READS: &[&str] = &["status", "history", "insight", "rate"];
/// Open connections at once; more are closed at accept. Each is a thread (BUG-03).
const MAX_CONNECTIONS: usize = 32;
/// The wallets the engine keeps, and the largest keystore it copies in (BUG-09). Foundry's
/// keystores are about 500 bytes.
const MAX_PAYERS: usize = 32;
const MAX_KEYSTORE: usize = 8 * 1024;
/// How often pending payments are looked up on chain (and once at start).
const RECONCILE_EVERY: Duration = Duration::from_secs(300);

/// What every connection shares.
pub struct Ctx {
    pub net: Network,
    pub store_path: PathBuf,
    pub db_path: PathBuf,
    /// One request that changes state at a time, across connections.
    pub busy: Mutex<()>,
}

pub fn run(socket: &Path, ctx: Ctx) -> Result<()> {
    harden();
    if let Some(dir) = socket.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o750)
            .create(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
    }
    // A socket left by a previous run; connecting to it would fail anyway.
    let _ = std::fs::remove_file(socket);
    // umask, not a chmod after bind: the socket is never connectable by others, even briefly.
    // SAFETY: umask only changes this process's file creation mask.
    let old = unsafe { libc::umask(0o117) };
    let listener = UnixListener::bind(socket);
    unsafe { libc::umask(old) };
    let listener = listener.with_context(|| format!("binding {}", socket.display()))?;
    eprintln!(
        "policy-engine daemon: {} on {}, store {}",
        socket.display(),
        ctx.net.name,
        ctx.store_path.display()
    );
    let ctx = Arc::new(ctx);
    {
        let ctx = Arc::clone(&ctx);
        // ponytail: fixed 5-minute poll; subscribe to new blocks if receipts must land sooner.
        std::thread::spawn(move || {
            loop {
                // Skipped while a request is open: nothing is settled under a payment in flight.
                if let Ok(_busy) = ctx.busy.try_lock()
                    && let Err(e) = Store::open(&ctx.store_path).and_then(|mut store| {
                        let mut history = storage::Writer::open(&ctx.db_path)?;
                        reconcile(&ctx.net, &ctx.store_path, &mut store, &mut history)
                    })
                {
                    eprintln!("reconcile: {e:#}");
                }
                std::thread::sleep(RECONCILE_EVERY);
            }
        });
    }
    let open = Arc::new(AtomicUsize::new(0));
    let mut backoff = Duration::ZERO;
    for stream in listener.incoming() {
        let s = match stream {
            Ok(s) => s,
            // Out of descriptors, say: wait instead of spinning and flooding the log (BUG-05).
            Err(e) => {
                if backoff.is_zero() {
                    eprintln!("accept: {e}; backing off");
                }
                backoff = (backoff * 2).clamp(Duration::from_millis(100), Duration::from_secs(1));
                std::thread::sleep(backoff);
                continue;
            }
        };
        backoff = Duration::ZERO;
        // Dropping `s` closes it: the client sees the connection end.
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let (ctx, n) = (Arc::clone(&ctx), Arc::clone(&open));
        let spawned = std::thread::Builder::new().spawn(move || {
            serve(s, &ctx);
            n.fetch_sub(1, Ordering::SeqCst);
        });
        if let Err(e) = spawned {
            open.fetch_sub(1, Ordering::SeqCst);
            eprintln!("connection: {e}");
        }
    }
    Ok(())
}

/// No ptrace attach or /proc/<pid>/mem by the user's processes, and no core file that could
/// hold a key or a password.
fn harden() {
    // SAFETY: plain syscalls on this process with constant arguments.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
        let zero = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        libc::setrlimit(libc::RLIMIT_CORE, &zero);
    }
}

fn serve(stream: UnixStream, ctx: &Ctx) {
    let mut c = match Conn::new(stream) {
        Ok(c) => c,
        Err(e) => return eprintln!("connection: {e}"),
    };
    loop {
        match c.read() {
            Ok(Read::Msg(m)) => handle(&mut c, ctx, m),
            Ok(Read::Bad(why)) => c.done("", Err(stop("bad_message", why))),
            Ok(Read::Eof) | Err(_) => return,
        }
    }
}

fn handle(c: &mut Conn, ctx: &Ctx, m: ToEngine) {
    match m {
        ToEngine::Hello { id, version } => {
            if version != VERSION {
                return c.done(
                    &id,
                    Err(stop(
                        "bad_version",
                        format!("this engine speaks version {VERSION}"),
                    )),
                );
            }
            let msg = match store::load(&ctx.store_path) {
                Ok(d) => FromEngine::Ready {
                    re: id,
                    version: VERSION,
                    network: ctx.net.name.into(),
                    chain_id: ctx.net.chain_id,
                    payers: d.payers.iter().map(|p| p.name.clone()).collect(),
                    password_set: d.password_hash.is_some(),
                    pipeline_reads: d.pipeline_reads,
                    watchdog: !d.watchdog_off,
                },
                Err(e) => return c.done(&id, Err(e.into())),
            };
            let _ = c.send(&msg);
        }
        ToEngine::Query {
            id,
            query: engine_proto::Query::Mandates,
        } => {
            // Reads the chain too, so it is answered here rather than in `query`.
            let r = query::reads_allowed(&ctx.store_path)
                .and_then(|_| recurring::list(ctx))
                .map(|data| (String::new(), data))
                .map_err(|e| stop("refused", format!("{e:#}")));
            c.done(&id, r);
        }
        ToEngine::Query {
            id,
            query: engine_proto::Query::Context,
        } => {
            let r = query::reads_allowed(&ctx.store_path)
                .and_then(|data| query::context(&data, &ctx.db_path, &ctx.net))
                .map(|data| (String::new(), data))
                .map_err(|e| stop("refused", format!("{e:#}")));
            c.done(&id, r);
        }
        ToEngine::Query {
            id,
            query: engine_proto::Query::Recent { results: true, .. },
        } => c.done(
            &id,
            Err(Stop {
                code: "unsupported",
                message:
                    "request results go back only once inference is local or billed through zkAPI"
                        .into(),
                data: json!({"query": "recent", "results": true}),
            }),
        ),
        ToEngine::Query { id, query } => {
            let r = query::answer(&query, &ctx.store_path, &ctx.db_path, ctx.net.chain_id)
                .map(|data| (String::new(), data))
                .map_err(|e| stop("refused", format!("{e:#}")));
            c.done(&id, r);
        }
        ToEngine::Submit {
            id,
            request,
            attachments,
        } => {
            // Reads change nothing, so they don't wait behind another client's card.
            let read =
                (request.get("intent").and_then(Value::as_str)).is_some_and(|i| READS.contains(&i));
            let _guard = (!read).then(|| ctx.busy.lock().unwrap_or_else(|p| p.into_inner()));
            let step = Step {
                request,
                attachments,
            };
            let r = submit(c, ctx, &id, &step);
            c.done(&id, r);
        }
        ToEngine::Sequence { id, steps } => {
            let _guard = ctx.busy.lock().unwrap_or_else(|p| p.into_inner());
            let r = sequence(c, ctx, &id, &steps);
            c.done(&id, r);
        }
        ToEngine::Admin { id, op } => {
            let _guard = ctx.busy.lock().unwrap_or_else(|p| p.into_inner());
            let r = admin(c, ctx, &id, op);
            c.done(&id, r);
        }
        ToEngine::Answer { id, .. } => c.done(
            &id,
            Err(stop("no_prompt", "nothing is waiting for an answer")),
        ),
    }
}

fn submit(c: &mut Conn, ctx: &Ctx, re: &str, step: &Step) -> Outcome {
    let text = step.request.to_string();
    let sha256 = alloy_primitives::hex::encode(Sha256::digest(text.as_bytes()));
    let parsed = input::parse_full(&text).map_err(|e| stop("bad_request", format!("{e:#}")))?;
    // Parsed, so `intent` is a known string.
    let intent = step.request["intent"].as_str().unwrap_or_default();
    let run = storage::run_id();
    storage::Writer::open(&ctx.db_path)?.add_request(&storage::NewRequest {
        run_id: &run,
        requested_at: parsed.requested_at,
        intent,
        sha256: &sha256,
        approver: c.peer.as_deref(),
        meta: &parsed.meta,
    })?;
    c.decided_at = None;
    let out = run_parsed(c, ctx, re, step, parsed, sha256, &run);
    let code = out.as_ref().map_or_else(|e| e.code, |_| "ok");
    if let Err(e) = (storage::Writer::open(&ctx.db_path))
        .and_then(|mut h| h.finish_request(&run, code, c.decided_at))
    {
        eprintln!("request {re}: could not record its outcome: {e:#}");
    }
    out
}

fn run_parsed(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    step: &Step,
    parsed: crate::types::Parsed,
    sha256: String,
    run: &str,
) -> Outcome {
    let now = store::now();
    if parsed.requested_at.saturating_add(STALE_AFTER) < now
        || parsed.requested_at > now.saturating_add(FUTURE_SLACK)
    {
        return Err(stop(
            "stale",
            format!(
                "requested_at is {}s from now; a request runs within {STALE_AFTER}s of the prompt",
                parsed.requested_at as i64 - now as i64
            ),
        ));
    }
    match parsed.request {
        Request::Pay(r) => pay::run(c, ctx, re, r, sha256, run, &step.attachments),
        _ if !step.attachments.is_empty() => {
            Err(stop("bad_request", "attachments go with a payment"))
        }
        Request::Config(r) => apply_config(c, ctx, re, &r),
        Request::Recurring(r) => recurring::create(c, ctx, re, r, sha256),
        Request::Declared(crate::types::Declared::Swap {
            payer,
            sell,
            buy,
            exact_sell,
            amount,
        }) => swap::run(
            c,
            ctx,
            re,
            swap::Request {
                payer,
                sell,
                buy,
                exact_sell,
                amount,
            },
            sha256,
            run,
        ),
        Request::Declared(d) => declared(c, ctx, re, d),
        Request::Read(r) => read(ctx, r),
    }
}

/// The intents that were Parsed-only (D91) and now run on the handlers of their typed
/// commands (D97). What is still not built answers `unsupported`.
fn declared(c: &mut Conn, ctx: &Ctx, re: &str, d: crate::types::Declared) -> Outcome {
    use crate::types::Declared;
    let bad = |what: &str, e: anyhow::Error| stop("bad_request", format!("{what}: {e:#}"));
    match d {
        Declared::Mandate {
            payer,
            action,
            mandates,
            pay_missed,
        } => {
            let mut store = Store::open(&ctx.store_path)?;
            let action = match action.as_str() {
                "revoke" => {
                    return recurring::change(
                        c,
                        ctx,
                        re,
                        &mut store,
                        &payer,
                        recurring::Op::Revoke,
                    );
                }
                "pause" => recurring::Action::Pause,
                "resume" => recurring::Action::Resume(pay_missed),
                _ => recurring::Action::Cancel,
            };
            let refs: Vec<recurring::MandateRef> = mandates
                .iter()
                .map(|m| {
                    let m = m.trim();
                    if let Some(id) = m.strip_prefix('#') {
                        return id.parse().map(recurring::MandateRef::Id).map_err(|_| {
                            stop("bad_request", format!("{m:?} is not a mandate id"))
                        });
                    }
                    Ok(
                        match crate::input::payee(m).map_err(|e| bad("mandates", e))? {
                            PayeeRef::Address(a) => recurring::MandateRef::Payee {
                                label: format!("{a:#x}"),
                                address: Some(a),
                            },
                            PayeeRef::Name(n) => recurring::MandateRef::Payee {
                                address: store.data.payee_by_name(&n).map(|p| p.address),
                                label: n,
                            },
                        },
                    )
                })
                .collect::<Result<_, Stop>>()?;
            recurring::change_many(c, ctx, re, &mut store, &payer, action, &refs)
        }
        Declared::Deposit {
            payer,
            action,
            deposit,
            gas,
            amount,
            sweep_gas,
        } => {
            let mut store = Store::open(&ctx.store_path)?;
            let eth = |s: Option<&str>, what: &str| -> Result<alloy_primitives::U256, Stop> {
                s.map(crate::input::eth)
                    .transpose()
                    .map(Option::unwrap_or_default)
                    .map_err(|e| bad(what, e))
            };
            let op = if action == "fund" {
                autopay::Op::Fund {
                    deposit: eth(deposit.as_deref(), "deposit")?,
                    gas: eth(gas.as_deref(), "gas")?,
                }
            } else {
                autopay::Op::Withdraw {
                    amount: match amount.as_deref() {
                        Some("all") | None => None,
                        Some(a) => Some(eth(Some(a), "amount")?),
                    },
                    sweep_gas,
                }
            };
            autopay::manage(c, ctx, re, &mut store, &payer, op)
        }
        Declared::TxControl { action, target } => {
            let store = Store::open(&ctx.store_path)?;
            if target == "stuck" {
                watch::walk_stuck(c, ctx, re, &store, &action)
            } else {
                watch::by_hash(c, ctx, re, &store, &target, action == "cancel")
            }
        }
        other => Err(Stop {
            code: "unsupported",
            message: other.message(),
            data: json!({ "intent": other.intent() }),
        }),
    }
}

/// A symbol as the engine prices it: `ETH` stands for WETH, anything else must be known.
pub(super) fn token_or_eth(
    ctx: &Ctx,
    data: &store::Data,
    symbol: &str,
) -> Result<tokens::Token, Stop> {
    let id = ctx.net.chain_id;
    if symbol == "ETH" {
        let address = tokens::weth(id).ok_or_else(|| {
            stop(
                "unsupported",
                format!("{} has no Uniswap to price ETH on", ctx.net.name),
            )
        })?;
        return Ok(tokens::Token {
            symbol: "ETH".into(),
            address,
            decimals: 18,
            pinned: true,
        });
    }
    tokens::find(id, data, symbol).map_err(|e| stop("unknown_token", format!("{e:#}")))
}

/// `rate` (D101): Uniswap v3's QuoterV2 on Sepolia, best of the fee tiers. Other networks
/// answer `unsupported`.
fn rate(ctx: &Ctx, data: &store::Data, base: &str, quote: &str, amount: Option<&str>) -> Outcome {
    let unsupported = |e: anyhow::Error| Stop {
        code: "unsupported",
        message: format!("{e:#}"),
        data: json!({ "intent": "rate" }),
    };
    if ctx.net.chain_id != tokens::SEPOLIA {
        return Err(unsupported(anyhow::anyhow!(
            "rates come from Uniswap v3 on Sepolia; {} has none",
            ctx.net.name
        )));
    }
    let (b, q) = (
        token_or_eth(ctx, data, base)?,
        token_or_eth(ctx, data, quote)?,
    );
    if b.address == q.address {
        return Err(stop("bad_request", "base and quote are the same token"));
    }
    let amount = amount.unwrap_or("1");
    let amount_in = tokens::units(amount, b.decimals)
        .map_err(|e| stop("bad_request", format!("amount: {e:#}")))?;
    let got = tokens::quote_in(&ctx.net, b.address, q.address, amount_in).map_err(unsupported)?;
    // The price of one `base`, from this quote.
    let one = alloy_primitives::U256::from(10u64).pow(alloy_primitives::U256::from(b.decimals));
    let per_one = got.amount.saturating_mul(one) / amount_in;
    Ok((
        String::new(),
        json!({
            "base": b.symbol, "quote": q.symbol,
            "amount_in": tokens::fmt(amount_in, b.decimals),
            "amount_out": tokens::fmt(got.amount, q.decimals),
            "rate": tokens::fmt(per_one, q.decimals),
            "source": format!("Uniswap v3 QuoterV2, fee tier {}%", f64::from(got.fee) / 10_000.0),
            "fee_tier": got.fee,
            "chain_id": ctx.net.chain_id,
            "fetched_at": store::now(),
        }),
    ))
}

/// A read intent, under the same gate as `query`.
fn read(ctx: &Ctx, r: ReadRequest) -> Outcome {
    let refused = |e: anyhow::Error| stop("refused", format!("{e:#}"));
    let data = match r {
        ReadRequest::Rate {
            base,
            quote,
            amount,
        } => {
            let data = query::reads_allowed(&ctx.store_path).map_err(refused)?;
            return rate(ctx, &data, &base, &quote, amount.as_deref());
        }
        ReadRequest::Status { sections, payees } => {
            let data = query::reads_allowed(&ctx.store_path).map_err(refused)?;
            query::status(ctx, &data, &sections, &payees).map_err(refused)?
        }
        ReadRequest::History(q) => {
            query::answer(&q, &ctx.store_path, &ctx.db_path, ctx.net.chain_id).map_err(refused)?
        }
        ReadRequest::Insight { sql } => query::answer(
            &engine_proto::Query::Sql { sql },
            &ctx.store_path,
            &ctx.db_path,
            ctx.net.chain_id,
        )
        .map_err(refused)?,
    };
    Ok((String::new(), data))
}

/// Runs each step as its own `submit` would, in order, holding the busy lock throughout so
/// no other request lands between them. Stops at the first step that doesn't succeed: a
/// later step (paying a payee) may depend on an earlier one (adding them).
fn sequence(c: &mut Conn, ctx: &Ctx, re: &str, steps: &[Step]) -> Outcome {
    // ponytail: a fixed bound keeps one prompt from queueing unbounded work; raise if needed.
    if steps.is_empty() || steps.len() > MAX_STEPS {
        return Err(stop(
            "bad_request",
            format!("a sequence has 1 to {MAX_STEPS} steps"),
        ));
    }
    let mut done = Vec::with_capacity(steps.len());
    for (i, step) in steps.iter().enumerate() {
        match submit(c, ctx, re, step) {
            Ok((message, data)) => {
                done.push(json!({"ok": true, "code": "ok", "message": message, "data": data}))
            }
            Err(e) => {
                done.push(
                    json!({"ok": false, "code": e.code, "message": e.message, "data": e.data}),
                );
                return Err(Stop {
                    code: e.code,
                    message: format!(
                        "step {} of {} stopped ({}); the steps after it did not run",
                        i + 1,
                        steps.len(),
                        e.message
                    ),
                    data: json!({ "steps": done }),
                });
            }
        }
    }
    Ok((
        format!("all {} steps done", steps.len()),
        json!({ "steps": done }),
    ))
}

/// Shows the proposed changes, asks yes/no, then the policy password when a change loosens
/// policy or adds trust, then saves. Nothing changes before both.
fn apply_config(c: &mut Conn, ctx: &Ctx, re: &str, req: &ConfigRequest) -> Outcome {
    let mut store = Store::open(&ctx.store_path)?;
    let config::Preview {
        data: mut new,
        lines,
        tags,
        links,
        renames,
        hides,
    } = config::preview(&store.data, req).map_err(|e| stop("bad_request", format!("{e:#}")))?;
    // A link needs its tag to exist, or to be added by this same request.
    let mut history = storage::Writer::open(&ctx.db_path)?;
    for (_, tag) in &links {
        if let Some(t) = tag
            && !tags.contains(t)
            && !history.tag_exists(t)?
        {
            return Err(stop(
                "unknown_tag",
                format!("there is no tag \"{t}\"; add it in the same request (tag_add)"),
            ));
        }
    }
    // Renames and hides act on tags that exist before this request, so a whole request is
    // refused before anything is shown if one can't apply (D98).
    let default = storage::DEFAULT_TAG;
    for (old, new_name) in &renames {
        if old == default || !history.tag_known(old)? {
            return Err(stop(
                "unknown_tag",
                format!("there is no tag \"{old}\" to rename"),
            ));
        }
        if history.tag_known(new_name)? || tags.contains(new_name) {
            return Err(stop(
                "bad_request",
                format!("there is already a tag called \"{new_name}\""),
            ));
        }
    }
    for t in &hides {
        if t == default || !history.tag_exists(t)? {
            return Err(stop(
                "unknown_tag",
                format!("there is no tag \"{t}\" to hide"),
            ));
        }
    }
    let lines: Vec<ConfigLine> = lines
        .into_iter()
        .map(|(text, needs_password)| ConfigLine {
            text,
            needs_password,
        })
        .collect();
    let needs_password = lines.iter().any(|l| l.needs_password);
    if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
        return Err(stop("declined", "the user declined the change"));
    }
    if needs_password {
        policy_password(c, re, &mut store, "a change loosens policy", vec![])?;
        new.password_hash = store.data.password_hash.clone();
    }
    store.data = new;
    store.save()?;
    for t in &tags {
        history.add_tag(t)?;
    }
    for (payee, tag) in &links {
        history.link_tag(*payee, tag.as_deref())?;
    }
    for (old, new_name) in &renames {
        history.rename_tag(old, new_name)?;
    }
    for t in &hides {
        history.set_tag_active(t, false)?;
    }
    Ok((
        format!("applied {} change(s)", req.changes.len()),
        Value::Null,
    ))
}

/// The first policy password is set outside the socket. Any `pe-clients` process can reach
/// the socket and the daemon can't tell the wallet from the pipeline, so whoever asked first
/// would own it (BUG-12).
const SET_IT_FIRST: &str = "no policy password is set. It is set outside the wallet: \
    `sudo -u policy-engine policy-engine password set` (scripts/demo.sh sets it for you)";

/// Asks for the policy password, up to three tries, and fewer once wrong guesses have
/// piled up (`tries`).
pub fn policy_password(
    c: &mut Conn,
    re: &str,
    store: &mut Store,
    reason: &str,
    details: Vec<String>,
) -> Result<(), Stop> {
    let Some(phc) = store.data.password_hash.clone() else {
        return Err(stop("no_password", SET_IT_FIRST));
    };
    let path = store.path().to_path_buf();
    tries::check(&path, "policy")?;
    for wrong_tries in 0..PASSWORD_TRIES {
        let prompt = Prompt::Password {
            reason: reason.into(),
            details: details.clone(),
            wrong_tries,
        };
        match c.ask(re, prompt)? {
            Answer::Secret { secret } => {
                if password::verify(&phc, &Zeroizing::new(secret)) {
                    return tries::right(&path, "policy");
                }
                tries::wrong(&path, "policy")?;
            }
            _ => return Err(stop("declined", "the user cancelled")),
        }
    }
    Err(stop("wrong_password", "three wrong policy passwords"))
}

fn new_password(c: &mut Conn, re: &str, store: &mut Store) -> Result<(), Stop> {
    match c.ask(re, Prompt::NewPassword)? {
        Answer::Secret { secret } => {
            let secret = Zeroizing::new(secret);
            if secret.chars().count() < MIN_PASSWORD {
                return Err(stop(
                    "weak_password",
                    format!("use at least {MIN_PASSWORD} characters"),
                ));
            }
            store.data.password_hash = Some(password::hash(&secret)?);
            Ok(())
        }
        _ => Err(stop("declined", "no password was chosen")),
    }
}

fn admin(c: &mut Conn, ctx: &Ctx, re: &str, op: Admin) -> Outcome {
    let mut store = Store::open(&ctx.store_path)?;
    let message = match op {
        Admin::PasswordSet => {
            policy_password(c, re, &mut store, "change the policy password", vec![])?;
            new_password(c, re, &mut store)?;
            "policy password set"
        }
        Admin::PipelineAllow => {
            policy_password(
                c,
                re,
                &mut store,
                "let the pipeline read history and caps",
                vec![],
            )?;
            store.data.pipeline_reads = true;
            "pipeline reads are on"
        }
        Admin::PipelineDeny => {
            store.data.pipeline_reads = false;
            "pipeline reads are off"
        }
        Admin::TagRemove { name } => {
            let tag = storage::Writer::open(&ctx.db_path)?
                .set_tag_active(&name, false)
                .map_err(|e| stop("bad_request", format!("{e:#}")))?;
            return Ok((format!("tag \"{tag}\" removed"), Value::Null));
        }
        Admin::ClearPending => return clear_pending(c, ctx, re, &mut store),
        // Same payments, higher fees, signed on a card: no policy password (D83).
        Admin::SpeedUp { hash } => return watch::by_hash(c, ctx, re, &store, hash.trim(), false),
        Admin::Cancel { hash } => return watch::by_hash(c, ctx, re, &store, hash.trim(), true),
        // Turning it off hides stuck payments from the user, so it takes the password;
        // turning it on doesn't (BUG-10).
        Admin::Watchdog { on } => {
            if !on {
                policy_password(
                    c,
                    re,
                    &mut store,
                    "stop asking about stuck payments",
                    vec![],
                )?;
            }
            eprintln!(
                "request {re}: watchdog {} by {}",
                if on { "on" } else { "off" },
                c.peer.as_deref().unwrap_or("?")
            );
            store.data.watchdog_off = !on;
            store.save()?;
            return Ok((
                format!("watchdog {}", if on { "on" } else { "off" }),
                Value::Null,
            ));
        }
        Admin::BatchMode { mode } => {
            let m = Mode::ALL
                .into_iter()
                .find(|m| m.code().eq_ignore_ascii_case(mode.trim()))
                .ok_or_else(|| stop("bad_request", "the modes are A, B, B.1 and B.2"))?;
            // What fails together is the user's choice: never changed without the password.
            policy_password(
                c,
                re,
                &mut store,
                "change the batching mode",
                vec![m.label().into(), m.example().into()],
            )?;
            let path = settings::path_for(&ctx.store_path);
            let mut s = Settings::load(&path)?;
            s.mode = Some(m);
            s.save(&path)?;
            store.save()?;
            return Ok((format!("batching mode is {}", m.label()), Value::Null));
        }
        Admin::MandatePause { payer, id } => {
            return recurring::change(c, ctx, re, &mut store, &payer, recurring::Op::Pause(id));
        }
        Admin::MandateResume {
            payer,
            id,
            pay_missed,
        } => {
            return recurring::change(
                c,
                ctx,
                re,
                &mut store,
                &payer,
                recurring::Op::Resume(id, pay_missed),
            );
        }
        Admin::MandateCancel { payer, id } => {
            return recurring::change(c, ctx, re, &mut store, &payer, recurring::Op::Cancel(id));
        }
        Admin::MandateRevoke { payer } => {
            return recurring::change(c, ctx, re, &mut store, &payer, recurring::Op::Revoke);
        }
        Admin::RecurringFund {
            payer,
            deposit,
            gas,
        } => {
            let eth = |s: &str, what: &str| -> Result<alloy_primitives::U256, Stop> {
                if s.trim().is_empty() {
                    return Ok(alloy_primitives::U256::ZERO);
                }
                crate::input::eth(s).map_err(|e| stop("bad_request", format!("{what}: {e:#}")))
            };
            let op = autopay::Op::Fund {
                deposit: eth(&deposit, "deposit")?,
                gas: eth(&gas, "gas")?,
            };
            return autopay::manage(c, ctx, re, &mut store, &payer, op);
        }
        Admin::RecurringWithdraw {
            payer,
            amount,
            sweep_gas,
        } => {
            let amount = amount
                .map(|a| crate::input::eth(&a))
                .transpose()
                .map_err(|e| stop("bad_request", format!("amount: {e:#}")))?;
            let op = autopay::Op::Withdraw { amount, sweep_gas };
            return autopay::manage(c, ctx, re, &mut store, &payer, op);
        }
        Admin::TokenAdd { address } => {
            let a = input::address(&address).map_err(|e| stop("bad_request", format!("{e:#}")))?;
            let id = ctx.net.chain_id;
            let known = tokens::list(id, &store.data);
            if let Some(t) = known.iter().find(|t| t.address == a) {
                return Err(stop(
                    "bad_request",
                    format!("{a} is already the token {}", t.symbol),
                ));
            }
            let (symbol, decimals) =
                tokens::describe(&ctx.net, a).map_err(|e| stop("bad_request", format!("{e:#}")))?;
            // A symbol may name one token only, and never ETH (D101).
            if symbol == "ETH" || known.iter().any(|t| t.symbol == symbol) {
                return Err(stop(
                    "bad_request",
                    format!("{a} calls itself {symbol}, which already names another asset"),
                ));
            }
            let line = |text: String| ConfigLine {
                text,
                needs_password: true,
            };
            let lines = vec![
                line(format!("Add the token {symbol} at {a} on {}", ctx.net.name)),
                line(format!(
                    "{decimals} decimals, as the token contract itself reports them"
                )),
                line("Payments in it count against your ETH caps at its Uniswap price; with no price they are refused.".into()),
            ];
            if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
                return Err(stop("declined", "the token was not added"));
            }
            policy_password(
                c,
                re,
                &mut store,
                "add a token",
                vec![format!("{symbol} {a}")],
            )?;
            store.data.tokens.push(tokens::AddedToken {
                chain_id: id,
                symbol: symbol.clone(),
                address: a,
                decimals,
            });
            store.save()?;
            return Ok((
                format!("token {symbol} added"),
                json!({"symbol": symbol, "address": a, "decimals": decimals}),
            ));
        }
        Admin::Slippage { bps } => {
            if bps == 0 || bps > settings::MAX_SLIPPAGE_BPS {
                return Err(stop(
                    "bad_request",
                    format!(
                        "slippage is 1 to {} basis points",
                        settings::MAX_SLIPPAGE_BPS
                    ),
                ));
            }
            let path = settings::path_for(&ctx.store_path);
            let mut s = Settings::load(&path)?;
            // Allowing more loss loosens policy (D101).
            if bps > s.slippage_bps() {
                policy_password(
                    c,
                    re,
                    &mut store,
                    "allow swaps to lose more to price movement",
                    vec![format!("{} -> {bps} basis points", s.slippage_bps())],
                )?;
            }
            s.slippage_bps = Some(bps);
            s.save(&path)?;
            store.save()?;
            return Ok((
                format!(
                    "swaps may lose at most {}% to slippage",
                    f64::from(bps) / 100.0
                ),
                Value::Null,
            ));
        }
        Admin::Eip7702 { payer, on } => {
            let message = eip7702::set(c, re, &mut store, &payer, on)?;
            return Ok((message, Value::Null));
        }
        Admin::BatchMethod { payer, method } => {
            let p =
                store.data.payer(&payer).cloned().ok_or_else(|| {
                    stop("unknown_payer", format!("no wallet called \"{payer}\""))
                })?;
            let m = match method.trim() {
                "contract" | "batch_payer" => Method::Contract,
                "7702" | "eip7702" => Method::Delegated,
                other => {
                    return Err(stop(
                        "bad_request",
                        format!("method {other:?}: \"contract\" or \"7702\""),
                    ));
                }
            };
            if m == Method::Delegated {
                eip7702::ensure(c, re, &store, &p.name, "batching payments")?;
                eip7702::batching_allowed(ctx, &p)?;
            }
            let path = settings::path_for(&ctx.store_path);
            let mut s = Settings::load(&path)?;
            // A first choice is free; changing a saved one is the password (D46).
            if s.method(&p.name).is_some_and(|old| old != m) {
                policy_password(
                    c,
                    re,
                    &mut store,
                    "change how this wallet batches",
                    vec![m.label().into()],
                )?;
            }
            s.set_method(&p.name, m);
            s.save(&path)?;
            store.save()?;
            return Ok((
                format!("\"{}\" batches with the {}", p.name, m.label()),
                Value::Null,
            ));
        }
        Admin::RecurringRotate { payer } => {
            return autopay::manage(c, ctx, re, &mut store, &payer, autopay::Op::Rotate);
        }
        Admin::Calibrate => {
            let path = crate::batch::state::path_for(&ctx.store_path);
            let mut st = crate::batch::state::State::load(&path)?;
            let p = crate::batch::calibrate::calibrate(&ctx.net)?;
            let block = p.block_gas_limit;
            st.set_profile(p);
            st.save(&path)?;
            return Ok((
                format!("gas measured and saved (block gas limit {block})"),
                Value::Null,
            ));
        }
        // Writes to the engine's disk and store: the password, and bounded (BUG-09).
        Admin::PayerAdd { name, keystore } => {
            policy_password(c, re, &mut store, "add a wallet", vec![name.clone()])?;
            let payer = add_payer(c, re, &mut store, &name, &keystore)?;
            store.save()?;
            return Ok((
                format!("wallet \"{}\" added", payer.name),
                json!({"name": payer.name, "address": payer.address}),
            ));
        }
    };
    store.save()?;
    Ok((message.into(), Value::Null))
}

/// Settles every pending payment on this chain that has a receipt, in both ledgers, by its
/// hash. A reverted receipt is applied too: the chain says no value moved (D77). The
/// payments of one batch share a hash and are settled from its logs (D81). Returns how
/// many transactions were settled. The caller holds `Ctx::busy`, so nothing is in flight.
pub fn reconcile(
    net: &Network,
    store_path: &Path,
    store: &mut Store,
    history: &mut storage::Writer,
) -> Result<usize> {
    let rows = history.pending(net.chain_id, 0)?;
    let mut hashes: BTreeSet<String> = rows.iter().map(|p| p.tx_hash.clone()).collect();
    hashes.extend(
        store
            .data
            .ledger
            .iter()
            .filter(|e| e.status == Status::Pending && e.chain_id == net.chain_id)
            .filter_map(|e| e.tx_hash.clone()),
    );
    let mut settled = 0;
    for hash in hashes {
        // One look at each hash it went out under, newest first, no waiting: no receipt yet
        // means next round. A mined cancel means none of its payments were made (D83).
        let sent = match history.broadcasts(&hash)? {
            Some((_, all)) => all
                .into_iter()
                .rev()
                .map(|(h, k, _)| (h, k == "cancel"))
                .collect(),
            None => vec![(hash.clone(), false)],
        };
        let Some((receipt, cancelled)) = sent
            .iter()
            .find_map(|(h, cancel)| cast::wait_receipt(net, h, 1).ok().map(|r| (r, *cancel)))
        else {
            continue;
        };
        let mine: Vec<_> = rows.iter().filter(|p| p.tx_hash == hash).collect();
        let payees: Vec<Address> = mine
            .iter()
            .filter_map(|p| p.payee_address.parse().ok())
            .collect();
        let paid = match mine.first() {
            _ if cancelled => vec![Some(false); mine.len()],
            Some(p) if payees.len() == mine.len() => batch::outcomes(
                net,
                store_path,
                &receipt,
                p.payer_address.parse().unwrap_or_default(),
                &p.run_id,
                &payees,
            ),
            _ => vec![Some(receipt.success); mine.len()],
        };
        let n = mine.len().max(1) as u64;
        for (p, paid) in mine.iter().zip(&paid) {
            let Some(paid) = *paid else { continue };
            let entry = store
                .data
                .ledger
                .iter()
                .find(|e| e.status == Status::Pending && e.history_id.as_deref() == Some(&p.tx_id))
                .map(|e| e.id);
            let signed = watch::signed_of(history, &receipt.tx_hash);
            if cancelled {
                batch::settle_cancelled(history, store, (&p.tx_id, entry), &receipt, n, signed)?;
            } else {
                batch::settle(
                    history,
                    store,
                    (&p.tx_id, entry),
                    &receipt,
                    (paid, n),
                    signed,
                )?;
            }
        }
        // Ledger entries with no history row: single payments from before D77.
        let ids: Vec<u64> = store
            .data
            .ledger
            .iter()
            .filter(|e| e.status == Status::Pending && e.tx_hash.as_deref() == Some(&hash))
            .filter(|e| {
                !mine
                    .iter()
                    .any(|p| e.history_id.as_deref() == Some(&p.tx_id))
            })
            .map(|e| e.id)
            .collect();
        for id in ids {
            store.settle(id, &receipt)?;
        }
        settled += 1;
    }
    // Due cycles of deposit-paid mandates, run by the executor key (D87, D88), then the
    // cycles paid or collected since the last look (D85). A failure here never blocks
    // settling payments; the next round tries again.
    if let Err(e) = autopay::tick(net, store_path, history) {
        eprintln!("recurring runs: {e:#}");
    }
    if let Err(e) = recurring::scan(net, store, history) {
        eprintln!("recurring scan: {e:#}");
    }
    Ok(settled)
}

/// Reconciles, then asks about each payment still pending on this chain. "Not paid" frees
/// cap allowance, so it needs the policy password (chosen here if none is set), asked once.
fn clear_pending(c: &mut Conn, ctx: &Ctx, re: &str, store: &mut Store) -> Outcome {
    let mut history = storage::Writer::open(&ctx.db_path)?;
    let settled = reconcile(&ctx.net, &ctx.store_path, store, &mut history)?;
    let stuck: Vec<store::LedgerEntry> = store
        .data
        .ledger
        .iter()
        .filter(|e| e.status == Status::Pending && e.chain_id == ctx.net.chain_id)
        .cloned()
        .collect();
    let (mut cleared, mut waiting, mut unlocked) = (0, 0, false);
    for e in &stuck {
        // Not paid is certain only once the payment's nonce went to another transaction:
        // until then it can still be mined (or re-broadcast) and move the money.
        if let Some(row) = &e.history_id
            && let Some((from, nonce)) = history.nonce_of(row)?
            && cast::mined_nonce(&ctx.net, from.parse().unwrap_or_default())? <= nonce
        {
            waiting += 1;
            continue;
        }
        let who = match store.data.payee_by_address(e.payee) {
            Some(p) => format!("{} {}", p.name, e.payee),
            None => e.payee.to_string(),
        };
        let lines = vec![
            ConfigLine {
                text: format!(
                    "{} ETH to {who}, {} min ago, tx {}",
                    fmt_eth(e.wei),
                    store::now().saturating_sub(e.timestamp) / 60,
                    e.tx_hash.as_deref().unwrap_or("not known")
                ),
                needs_password: false,
            },
            ConfigLine {
                text: "No receipt. Mark it not paid? It stops counting toward the weekly cap."
                    .into(),
                needs_password: true,
            },
        ];
        match c.ask(re, Prompt::Confirm { lines })? {
            Answer::Yes => {}
            Answer::No => continue,
            _ => break,
        }
        if !unlocked {
            policy_password(c, re, store, "mark a payment not paid", vec![])?;
            unlocked = true;
        }
        store.settle_not_paid(e.id)?;
        if let Some(row) = &e.history_id
            && let Err(err) = history.abandon(row)
        {
            eprintln!("ledger entry {}: {err:#}", e.id);
        }
        cleared += 1;
    }
    Ok((
        format!(
            "{settled} settled from the chain, {cleared} marked not paid, {} left pending ({waiting} can still be mined: their nonce is not used yet)",
            stuck.len() - cleared
        ),
        json!({"settled": settled, "cleared": cleared, "left": stuck.len() - cleared, "waiting": waiting}),
    ))
}

/// Copies a keystore (still encrypted) into the engine's keystore folder after its password
/// proves which address it holds. Adding a wallet adds no trust: every send from it needs
/// that password again.
fn add_payer(
    c: &mut Conn,
    re: &str,
    store: &mut Store,
    name: &str,
    keystore: &Value,
) -> Result<Payer, Stop> {
    let name = input::name(name).map_err(|e| stop("bad_request", format!("{e:#}")))?;
    input::account(&name).map_err(|e| stop("bad_request", format!("{e:#}")))?;
    if store.data.payer(&name).is_some() {
        return Err(stop("exists", format!("a wallet called \"{name}\" exists")));
    }
    if store.data.payers.len() >= MAX_PAYERS {
        return Err(stop(
            "bad_request",
            format!("the engine keeps at most {MAX_PAYERS} wallets"),
        ));
    }
    let bytes = serde_json::to_vec(keystore).map_err(anyhow::Error::from)?;
    if bytes.len() > MAX_KEYSTORE {
        return Err(stop(
            "bad_request",
            format!("a keystore is at most {MAX_KEYSTORE} bytes"),
        ));
    }
    let mut address = None;
    for wrong_tries in 0..PASSWORD_TRIES {
        let prompt = Prompt::KeystorePassword {
            wallet: name.clone(),
            wrong_tries,
        };
        let secret = match c.ask(re, prompt)? {
            Answer::Secret { secret } => Zeroizing::new(secret),
            _ => return Err(stop("declined", "the user cancelled")),
        };
        match sign::unlock(&bytes, &secret).map_err(|e| stop("bad_request", format!("{e:#}")))? {
            Some(key) => {
                address = Some(sign::address_of(&key));
                break;
            }
            None => continue,
        }
    }
    let address =
        address.ok_or_else(|| stop("wrong_password", "three wrong keystore passwords"))?;
    if let Some(p) = store.data.payers.iter().find(|p| p.address == address) {
        return Err(stop(
            "exists",
            format!("{address} is already the wallet \"{}\"", p.name),
        ));
    }
    let dir = pay::keystore_dir()?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(anyhow::Error::from)?;
    let path = dir.join(&name);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .with_context(|| format!("writing {}", path.display()))?;
    std::io::Write::write_all(&mut f, &bytes).map_err(anyhow::Error::from)?;
    let payer = Payer {
        name: name.clone(),
        address,
        account: name,
        tx_cap_wei: None,
        weekly_cap_wei: None,
    };
    store.data.payers.push(payer.clone());
    store.data.validate()?;
    Ok(payer)
}
