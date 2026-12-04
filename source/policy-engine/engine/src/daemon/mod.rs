//! f03_engine_refactor. `policy-engine daemon`: the engine as a long-running process behind
//! a Unix socket (D72). Clients (the wallet, later the pipeline) send JSON lines from
//! `engine-proto`; the daemon asks the user through them (approval card, policy password)
//! and is the only process that reads the store, the history or the keystores.
//!
//! Isolation: run as the `policy-engine` OS user (systemd), the socket is 0660 so only the
//! `pe-clients` group can connect, the process is not dumpable and writes no core files. A
//! signing key exists only while the approval card's keystore password is being used.

pub mod activity;
pub mod autopay;
pub mod batch;
pub mod conn;
pub mod decisions;
pub mod graphql;
pub mod indexer;
pub mod ledger;
pub mod moveout;
pub mod net;
pub mod pay;
pub mod recurring;
pub mod request;
pub mod settings;
pub mod sign;
pub mod simulate;
pub mod tags;
pub mod tor;
pub mod tries;
pub mod wallet;
pub mod watch;

use std::collections::BTreeSet;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alloy_primitives::Address;
use anyhow::{Context, Result};
use engine_proto::{Answer, ConfigLine, FromEngine, Prompt, Step, ToEngine, VERSION};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::input::fmt_eth;
use crate::store::{self, Payer, Status, Store};
use crate::types::{Declared, DirectoryRequest, Network, ReadRequest, Request};
use crate::{cast, config, input, password, query, rates, storage};

use conn::{Conn, Outcome, Read, Stop, stop};

const PASSWORD_TRIES: u32 = 3;
const MAX_STEPS: usize = 8;
/// A request whose `requested_at` is older than this is refused as `stale` (D91): a payload
/// held in a queue or replayed can't run long after the user asked.
const STALE_AFTER: u64 = 600;
/// How far ahead of the engine's clock `requested_at` may be (clock skew).
const FUTURE_SLACK: u64 = 60;
/// Intents answered without a card or the busy lock.
const READS: &[&str] = &["status", "history", "insight", "rate", "activity"];
/// Open connections at once; more are closed at accept. Each is a thread (BUG-03).
const MAX_CONNECTIONS: usize = 32;
/// The wallets the engine keeps, and the largest keystore it copies in (BUG-09). Foundry's
/// keystores are about 500 bytes.
const MAX_PAYERS: usize = 32;
const MAX_KEYSTORE: usize = 8 * 1024;
/// How often pending payments are looked up on chain (and once at start).
const RECONCILE_EVERY: Duration = Duration::from_secs(300);

/// What every connection shares, and, through `Ctx::request`, what one request runs with.
pub struct Ctx {
    /// In the daemon's shared context: the network it started on (`--network`,
    /// POLICY_RPC_URL), used until the user picks one. In a request's: the active network
    /// through its provider, looked up once at the start (D92).
    pub net: Network,
    pub store_path: PathBuf,
    pub db_path: PathBuf,
    /// One request that changes state at a time, across connections.
    pub busy: Arc<Mutex<()>>,
}

pub fn run(socket: &Path, ctx: Ctx) -> Result<()> {
    harden();
    // Off unless EF_OTEL=1; then spans and metrics to a collector on this machine only.
    if telemetry::init("policy-engine") {
        eprintln!("policy-engine daemon: telemetry on (docs/OBSERVABILITY.md)");
    }
    // Tor for chain traffic as saved (on unless turned off), before any call goes out (D185).
    tor::init(!Store::open(&ctx.store_path)?.data.tor_off)?;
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
        "policy-engine daemon: {} on {}, store {}, chain traffic {}",
        socket.display(),
        ctx.net.name,
        ctx.store_path.display(),
        if tor::on() {
            format!("through Tor at {}", tor::addr())
        } else {
            "direct (Tor off)".into()
        }
    );
    let ctx = Arc::new(ctx);
    {
        let ctx = Arc::clone(&ctx);
        // ponytail: fixed 5-minute poll; subscribe to new blocks if receipts must land sooner.
        std::thread::spawn(move || {
            loop {
                // Skipped while a request is open: nothing is settled under a payment in flight.
                // Every network with something to settle or run, not just the active one.
                if let Ok(_busy) = ctx.busy.try_lock() {
                    // One trace per pass: the chain calls it made, and whether it worked.
                    let mut span = telemetry::Span::root("engine.reconcile");
                    let _in = span.enter();
                    let mut outcome = "ok";
                    if let Err(e) = Store::open(&ctx.store_path).and_then(|mut store| {
                        let mut history = storage::Writer::open(&ctx.db_path)?;
                        for n in net::served(&ctx.net, &store.data, &history) {
                            if let Err(e) = reconcile(&n, &ctx.store_path, &mut store, &mut history)
                            {
                                outcome = "error";
                                eprintln!("reconcile on {}: {e:#}", n.name);
                            }
                        }
                        Ok(())
                    }) {
                        outcome = "error";
                        eprintln!("reconcile: {e:#}");
                    }
                    span.set("reconcile.outcome", outcome);
                    if outcome != "ok" {
                        span.fail();
                    }
                    telemetry::count("ef_engine_reconcile_runs_total", &[("outcome", outcome)]);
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
        connections(&open);
        let (ctx, n) = (Arc::clone(&ctx), Arc::clone(&open));
        let spawned = std::thread::Builder::new().spawn(move || {
            serve(s, &ctx);
            n.fetch_sub(1, Ordering::SeqCst);
            connections(&n);
        });
        if let Err(e) = spawned {
            open.fetch_sub(1, Ordering::SeqCst);
            connections(&open);
            eprintln!("connection: {e}");
        }
    }
    Ok(())
}

fn connections(open: &AtomicUsize) {
    let n = open.load(Ordering::SeqCst);
    telemetry::gauge(
        "ef_engine_connections",
        &[],
        i64::try_from(n).unwrap_or(i64::MAX),
    );
}

/// No ptrace attach or /proc/<pid>/mem by the user's processes, and no core file that could
/// hold a key or a password. macOS: PT_DENY_ATTACH refuses any debugger from now on (D195).
fn harden() {
    // SAFETY: plain syscalls on this process with constant arguments.
    unsafe {
        #[cfg(target_os = "linux")]
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
        #[cfg(target_os = "macos")]
        libc::ptrace(libc::PT_DENY_ATTACH, 0, std::ptr::null_mut(), 0);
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

/// Every intent the engine knows: anything else is counted as `other`, so a client can't
/// grow the metrics with made-up names.
const INTENTS: &[&str] = &[
    "pay",
    "recurring",
    "directory",
    "request",
    "network",
    "wallet",
    "settings",
    "preferences",
    "mandate",
    "deposit",
    "tx_control",
    "swap",
    "status",
    "history",
    "insight",
    "rate",
    "activity",
];

fn msg_type(m: &ToEngine) -> &'static str {
    match m {
        ToEngine::Hello { .. } => "hello",
        ToEngine::Submit { .. } => "submit",
        ToEngine::Sequence { .. } => "sequence",
        ToEngine::Query { .. } => "query",
        ToEngine::Answer { .. } => "answer",
        ToEngine::Strike { .. } => "strike",
        ToEngine::Authorize { .. } => "authorize",
    }
}

/// One client message inside an `engine.message` span, a child of the client's span when the
/// message carried a `traceparent` (docs/OBSERVABILITY.md). It records the message type, the
/// intent, the number of steps and the result code; nothing from the request itself.
fn handle(c: &mut Conn, ctx: &Ctx, m: ToEngine) {
    let trace = c.trace.take();
    if !telemetry::enabled() {
        return handle_msg(c, ctx, m);
    }
    let kind = msg_type(&m);
    let id = conn::id_of(&m).to_string();
    let intent = match &m {
        ToEngine::Submit { request, .. } => {
            let i = request.get("intent").and_then(Value::as_str).unwrap_or("");
            Some(
                INTENTS
                    .iter()
                    .find(|k| **k == i)
                    .copied()
                    .unwrap_or("other"),
            )
        }
        _ => None,
    };
    let mut span = telemetry::Span::remote(trace.as_deref(), "engine.message");
    span.set("msg.type", kind);
    if let Some(i) = intent {
        span.set("intent", i);
    }
    if let ToEngine::Sequence { steps, .. } = &m {
        span.set("steps", steps.len());
    }
    let started = std::time::Instant::now();
    {
        let _in = span.enter();
        c.last_done = None;
        handle_msg(c, ctx, m);
    }
    // A `hello` is answered with `ready`, not `done`.
    let code = match &c.last_done {
        Some((re, code)) if *re == id => code.clone(),
        _ => "ok".to_string(),
    };
    span.code(&code);
    telemetry::count(
        "ef_engine_messages_total",
        &[("type", kind), ("code", &code)],
    );
    telemetry::observe(
        "ef_engine_message_seconds",
        &[("type", kind)],
        started.elapsed().as_secs_f64(),
    );
    if let Some(i) = intent {
        telemetry::count(
            "ef_engine_requests_total",
            &[("intent", i), ("code", &code)],
        );
    }
}

fn handle_msg(c: &mut Conn, ctx: &Ctx, m: ToEngine) {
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
                Ok(d) => {
                    let (network, chain_id, rpc, networks) = net::ready(&ctx.net, &d);
                    FromEngine::Ready {
                        re: id,
                        version: VERSION,
                        network: network.into(),
                        chain_id,
                        rpc,
                        networks,
                        payers: d.payers.iter().map(|p| p.name.clone()).collect(),
                        password_set: d.password_hash.is_some(),
                        // Whether reads answer, so setgid mode reads as on (I42).
                        pipeline_reads: d.reads_open(),
                        watchdog: !d.watchdog_off,
                        tor: !d.tor_off,
                        flagged: guard::flagged(&ctx.db_path, store::now()),
                        cancel_due: (d.cancel_due.iter())
                            .filter(|m| m.chain_id == chain_id)
                            .filter_map(|m| {
                                let payer = d.payers.iter().find(|p| p.address == m.payer)?;
                                Some(engine_proto::DueCancel {
                                    payer: payer.name.clone(),
                                    id: m.id,
                                    payee: m.payee.clone(),
                                })
                            })
                            .collect(),
                    }
                }
                Err(e) => return c.done(&id, Err(e.into())),
            };
            let _ = c.send(&msg);
        }
        ToEngine::Query {
            id,
            query: engine_proto::Query::Mandates,
        } => {
            // Reads the chain too, so it is answered here rather than in `query`.
            let r = ctx.request().and_then(|ctx| {
                query::reads_allowed(&ctx.store_path)
                    .and_then(|_| recurring::list(&ctx))
                    .map(|data| (String::new(), data))
                    .map_err(|e| stop("refused", format!("{e:#}")))
            });
            c.done(&id, r);
        }
        ToEngine::Query {
            id,
            query: engine_proto::Query::Context,
        } => {
            // On the active network, so its mandates and provider are the ones listed.
            let r = ctx.request().and_then(|ctx| {
                query::reads_allowed(&ctx.store_path)
                    .and_then(|data| query::context(&data, &ctx.db_path, &ctx.net))
                    .map(|data| (String::new(), data))
                    .map_err(|e| stop("refused", format!("{e:#}")))
            });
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
            let r = ctx.request().and_then(|ctx| {
                if matches!(
                    query,
                    engine_proto::Query::Log { .. } | engine_proto::Query::Sql { .. }
                ) {
                    refresh_chain(&ctx);
                }
                query::answer(&query, &ctx.store_path, &ctx.db_path, ctx.net.chain_id)
                    .map(|data| (String::new(), data))
                    .map_err(|e| stop("refused", format!("{e:#}")))
            });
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
            // `network` works on the shared context, so a provider that can't be reached never
            // blocks switching away from it. `wallet`, `settings` and `preferences` need no
            // chain, so a provider that is down doesn't stop them either. `tx_control` works on
            // the payment's own network, active or not (D92, D135).
            let r = if matches!(
                step.request.get("intent").and_then(Value::as_str),
                Some("network" | "wallet" | "settings" | "preferences" | "tx_control")
            ) {
                submit(c, ctx, &id, &step)
            } else {
                ctx.request().and_then(|ctx| submit(c, &ctx, &id, &step))
            };
            respond(c, ctx, &id, "submit", r);
        }
        ToEngine::Sequence { id, steps } => {
            let _guard = ctx.busy.lock().unwrap_or_else(|p| p.into_inner());
            let r = ctx.request().and_then(|ctx| sequence(c, &ctx, &id, &steps));
            respond(c, ctx, &id, "sequence", r);
        }
        ToEngine::Answer { id, .. } => c.done(
            &id,
            Err(stop("no_prompt", "nothing is waiting for an answer")),
        ),
        // Counted only; no prompt and no lock: a strike never waits behind a card (D141).
        ToEngine::Strike { id, why } => {
            let why: String = why.chars().filter(|c| !c.is_control()).take(200).collect();
            let r = storage::Writer::open(&ctx.db_path)
                .and_then(|mut history| guard::strike(&mut history, store::now()))
                .map(|newly| {
                    telemetry::count("ef_engine_strikes_total", &[]);
                    eprintln!("request {id}: prompt guard strike: {why}");
                    let message = if newly {
                        "strike recorded; the session is flagged for 24 hours"
                    } else {
                        "strike recorded"
                    };
                    (message.to_string(), json!({ "flagged": newly }))
                })
                .map_err(Into::into);
            c.done(&id, r);
        }
        // The policy password for a wallet-run action (a zkAPI money move): the same prompt,
        // check and lock-out as any other, and nothing else changes. Under the lock, like a
        // card, so a legacy hash upgrade can't race another request's store save.
        ToEngine::Authorize {
            id,
            reason,
            details,
        } => {
            let _guard = ctx.busy.lock().unwrap_or_else(|p| p.into_inner());
            let clean = |s: String, n: usize| -> String {
                s.chars().filter(|c| !c.is_control()).take(n).collect()
            };
            let reason = format!("zkAPI: {}", clean(reason, 120));
            let details: Vec<String> = details
                .into_iter()
                .take(16)
                .map(|d| clean(d, 200))
                .collect();
            let r = Store::open(&ctx.store_path)
                .map_err(Stop::from)
                .and_then(|mut store| {
                    policy_password(c, &id, &mut store, &reason, details)?;
                    store.save()?;
                    Ok(("authorized".to_string(), json!({ "authorized": true })))
                });
            c.done(&id, r);
        }
    }
}

/// `ens::resolve` as a `Stop` (D106): off Sepolia an unsaved name is `unsupported`; on
/// Sepolia a failed lookup is `code`.
pub(crate) fn resolve_ens(
    net: &Network,
    name: &str,
    code: &'static str,
) -> Result<crate::ens::Resolved, Stop> {
    crate::ens::resolve(net, name).map_err(|e| {
        let code = if net.chain_id == crate::ens::SEPOLIA {
            code
        } else {
            "unsupported"
        };
        // The user gets the engine's sentence; cast's own error (revert data and all) is logged.
        eprintln!("ENS lookup of {name}: {e:#}");
        stop(code, e.to_string())
    })
}

/// Sends the `done` of a `submit` or `sequence` message and records it in
/// `responses` with the requests it ran (D103). A failed record is logged; it never changes
/// the answer.
fn respond(c: &mut Conn, ctx: &Ctx, re: &str, kind: &str, r: Outcome) {
    let runs = std::mem::take(&mut c.runs);
    let (ok, code, message, data) = match &r {
        Ok((m, d)) => (true, "ok", m.as_str(), d),
        Err(s) => (false, s.code, s.message.as_str(), &s.data),
    };
    let logged = storage::Writer::open(&ctx.db_path).and_then(|mut h| {
        h.add_response(&storage::NewResponse {
            re,
            kind,
            run_ids: &runs,
            peer: c.peer.as_deref(),
            ok,
            code,
            message,
            data,
        })
    });
    if let Err(e) = logged {
        eprintln!("request {re}: could not record the response: {e:#}");
    }
    c.done(re, r);
}

/// `cast publish`, recording the node's error with the transaction's hash when it fails
/// (D103). `stage` names what was being sent (`payment`, `speed_up`, ...).
pub(crate) fn publish(
    net: &Network,
    history: &mut storage::Writer,
    raw: &str,
    run: Option<&str>,
    stage: &str,
) -> Result<String> {
    let mut span = telemetry::Span::start("engine.publish");
    span.set("tx.stage", stage).set("network", net.name);
    let sent = publish_unobserved(net, history, raw, run, stage);
    let outcome = if sent.is_ok() { "ok" } else { "refused" };
    span.code(outcome);
    telemetry::count(
        "ef_engine_tx_published_total",
        &[("stage", stage), ("outcome", outcome)],
    );
    sent
}

fn publish_unobserved(
    net: &Network,
    history: &mut storage::Writer,
    raw: &str,
    run: Option<&str>,
    stage: &str,
) -> Result<String> {
    cast::publish(net, raw).inspect_err(|e| {
        let hash = cast::raw_tx_hash(raw).ok();
        if let Err(w) =
            history.node_error(net.chain_id, hash.as_deref(), run, stage, &format!("{e:#}"))
        {
            eprintln!("recording a node error: {w:#}");
        }
    })
}

fn submit(c: &mut Conn, ctx: &Ctx, re: &str, step: &Step) -> Outcome {
    let text = step.request.to_string();
    let sha256 = alloy_primitives::hex::encode(Sha256::digest(text.as_bytes()));
    let mut parsed = input::parse_full(&text).map_err(|e| stop("bad_request", format!("{e:#}")))?;
    // Refusals that need no lock and no chain are answered before anything is written, so
    // a client can't grow the history with requests that never run (BUG-03).
    fresh(parsed.requested_at)?;
    if !step.attachments.is_empty() && !matches!(parsed.request, Request::Pay(_)) {
        return Err(stop("bad_request", "attachments go with a payment"));
    }
    if matches!(&parsed.request, Request::Read(r) if !matches!(r, ReadRequest::Rate { .. })) {
        query::reads_allowed(&ctx.store_path).map_err(|e| stop("refused", format!("{e:#}")))?;
    }
    // Parsed, so `intent` is a known string.
    let intent = step.request["intent"].as_str().unwrap_or_default();
    let run = storage::run_id();
    storage::Writer::open(&ctx.db_path)?.add_request(&storage::NewRequest {
        run_id: &run,
        requested_at: parsed.requested_at,
        intent,
        sha256: &sha256,
        approver: c.peer.as_deref(),
    })?;
    // Nothing in a run reads the metadata but who asked (D201); it is stored once the request has run.
    let meta = std::mem::take(&mut parsed.meta);
    c.decided_at = None;
    c.runs.push(run.clone());
    c.origin = origin_of(&meta);
    // An agent pays, asks, schedules and reads; what changes the rules or the wallet is asked for
    // in the wallet itself (D221). Refused here whatever the pipeline let through.
    if c.origin.is_some() && !AGENT_INTENTS.contains(&intent) {
        c.origin = None;
        let refused = Err(stop(
            "refused",
            format!(
                "{intent} isn't available to an external agent; change it in the wallet instead"
            ),
        ));
        if let Err(e) = storage::Writer::open(&ctx.db_path)
            .and_then(|mut h| h.finish_request(&run, "refused", None, &[]))
        {
            eprintln!("request {re}: could not record its outcome: {e:#}");
        }
        return refused;
    }
    c.decisions.clear();
    let out = run_parsed(c, ctx, re, step, parsed, sha256, &run);
    c.origin = None;
    let decisions = std::mem::take(&mut c.decisions);
    if !decisions.is_empty()
        && let Err(e) =
            storage::Writer::open(&ctx.db_path).and_then(|mut h| h.add_decisions(&run, &decisions))
    {
        eprintln!("request {re}: could not record its policy decisions: {e:#}");
    }
    let code = out.as_ref().map_or_else(|e| e.code, |_| "ok");
    let kept: &[(u16, String)] = if out.is_ok() { &meta } else { &[] };
    if let Err(e) = (storage::Writer::open(&ctx.db_path))
        .and_then(|mut h| h.finish_request(&run, code, c.decided_at, kept))
    {
        eprintln!("request {re}: could not record its outcome: {e:#}");
    }
    out
}

/// A request runs within `STALE_AFTER` of the prompt that made it, and not from the future.
fn fresh(requested_at: u64) -> std::result::Result<(), Stop> {
    let now = store::now();
    if requested_at.saturating_add(STALE_AFTER) < now
        || requested_at > now.saturating_add(FUTURE_SLACK)
    {
        return Err(stop(
            "stale",
            format!(
                "requested_at is {}s from now; a request runs within {STALE_AFTER}s of the prompt",
                requested_at as i64 - now as i64
            ),
        ));
    }
    Ok(())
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
    match parsed.request {
        Request::Pay(r) => pay::run(c, ctx, re, r, sha256, run, &step.attachments),
        Request::Directory(r) => apply_config(c, ctx, re, &r),
        Request::Recurring(r) => recurring::create(c, ctx, re, r, sha256),
        Request::PaymentRequest(r) => request::run(c, ctx, re, r, run),
        Request::Declared(Declared::Network {
            action,
            network,
            rpc,
            url,
        }) => net::intent(
            c,
            ctx,
            re,
            &action,
            &network,
            rpc.as_deref(),
            url.as_deref(),
        ),
        Request::Declared(Declared::Wallet { action, name }) => {
            wallet::intent(c, ctx, re, &action, &name)
        }
        Request::Declared(Declared::Settings { action }) => settings::settings(c, ctx, re, &action),
        Request::Declared(Declared::Preferences {
            batch_mode,
            recurring_method,
            watchdog,
            speedup_limit,
            tor,
            unsaved_payees,
            payee_cooloff_hours,
        }) => settings::preferences(
            c,
            ctx,
            re,
            (batch_mode.as_deref(), recurring_method.as_deref(), watchdog),
            (speedup_limit.as_deref(), tor),
            (unsaved_payees.as_deref(), payee_cooloff_hours),
        ),
        Request::Declared(Declared::Mandate {
            payer,
            action,
            mandates,
            pay_missed,
        }) => {
            let op = match action.as_str() {
                "pause" => recurring::Op::Pause,
                "resume" => recurring::Op::Resume(pay_missed),
                "cancel" => recurring::Op::Cancel,
                _ => recurring::Op::Revoke,
            };
            let mut store = Store::open(&ctx.store_path)?;
            recurring::change(c, ctx, re, &mut store, &payer, op, &mandates)
        }
        Request::Declared(Declared::Deposit {
            payer,
            action,
            deposit,
            gas,
            amount,
            sweep_gas,
        }) => manage_deposit(
            c,
            ctx,
            re,
            &payer,
            &action,
            (deposit, gas, amount, sweep_gas),
        ),
        Request::Declared(Declared::TxControl { action, target }) => {
            tx_control(c, ctx, re, &action, target.as_deref())
        }
        Request::Declared(d) => Err(Stop {
            code: "unsupported",
            message: d.message(),
            data: json!({ "intent": d.intent() }),
        }),
        Request::Read(r) => read(ctx, r),
    }
}

/// On Ephemery, with the indexer's token set and reads allowed, stores the wallets' new chain
/// transfers before a history or SQL read answers (D147), so "my last 5 transactions" includes
/// money received and payments made outside the wallet. Best effort: a wallet synced in the
/// last 30 s is skipped, and a failure is logged and the read answers from what is stored.
/// The sync runs on its own thread and the read waits for it at most [`SYNC_WAIT`], so a slow
/// indexer never holds a read for its 20 s timeouts; one sync runs at a time, and a read that
/// finds one running answers at once. After a failure the indexer isn't asked again for
/// [`SYNC_RETRY_SECS`]. The stored rows' names are brought up to date with the store first,
/// whether or not the indexer is asked.
fn refresh_chain(ctx: &Ctx) {
    let Ok(data) = store::load(&ctx.store_path) else {
        return;
    };
    if !data.reads_open() {
        return;
    }
    if let Err(e) = storage::Writer::open(&ctx.db_path)
        .and_then(|mut w| w.name_chain_counterparties(&activity::known_names(&data)))
    {
        eprintln!("chain names: {e:#}");
    }
    let now = store::now();
    if ctx.net.name != "ephemery"
        || data.payers.is_empty()
        || now < SYNC_FAILED_AT.load(Ordering::Relaxed) + SYNC_RETRY_SECS
        || SYNCING.swap(true, Ordering::AcqRel)
    {
        return;
    }
    let (net, db_path) = (ctx.net.clone(), ctx.db_path.clone());
    let (done, wait) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let wallets: Vec<_> = (data.payers.iter())
            .map(|p| (p.name.clone(), p.address))
            .collect();
        // Caught so a panic can't leave SYNCING set and stop every later sync.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let ix = indexer::connect().context("connecting")?;
            activity::sync(&*ix, &net, &data, &wallets, &db_path, true)
        }));
        SYNCING.store(false, Ordering::Release);
        if !matches!(r, Ok(Ok(_))) {
            SYNC_FAILED_AT.store(now, Ordering::Relaxed);
            let why = match r {
                Ok(Err(e)) => format!("{e:#}"),
                _ => "panicked".into(),
            };
            eprintln!("chain sync: {why} (not retried for {SYNC_RETRY_SECS} s)");
        }
        let _ = done.send(());
    });
    let _ = wait.recv_timeout(SYNC_WAIT);
}

/// How long `refresh_chain` leaves the indexer alone after a failed sync.
const SYNC_RETRY_SECS: u64 = 60;
/// How long a read waits for `refresh_chain`'s sync before answering from the stored rows.
const SYNC_WAIT: Duration = Duration::from_secs(3);
/// When `refresh_chain`'s last sync failed, in unix seconds.
static SYNC_FAILED_AT: AtomicU64 = AtomicU64::new(0);
/// Whether a `refresh_chain` sync is running.
static SYNCING: AtomicBool = AtomicBool::new(false);

/// A read intent, under the same gate as `query`.
fn read(ctx: &Ctx, r: ReadRequest) -> Outcome {
    let refused = |e: anyhow::Error| stop("refused", format!("{e:#}"));
    let data = match r {
        // Planning and display, so a short-lived cached quote is fine; a swap quotes with
        // `fresh: true` and checks the age (rates.rs).
        ReadRequest::Rate {
            base,
            quote,
            amount,
        } => rates::quote(&ctx.net, &base, &quote, amount.as_deref(), false)
            .map(|r| r.json())
            .map_err(|e| Stop {
                code: e.code(),
                message: e.to_string(),
                data: e.into_data(),
            })?,
        ReadRequest::Status { sections, payees } => {
            let data = query::reads_allowed(&ctx.store_path).map_err(refused)?;
            query::status(ctx, &data, &sections, &payees).map_err(refused)?
        }
        ReadRequest::History(q) => {
            refresh_chain(ctx);
            query::answer(&q, &ctx.store_path, &ctx.db_path, ctx.net.chain_id).map_err(refused)?
        }
        ReadRequest::Activity {
            wallets,
            direction,
            counterparty,
            unsynced,
            since,
            limit,
        } => {
            let data = query::reads_allowed(&ctx.store_path).map_err(refused)?;
            activity::on_ephemery(&ctx.net)?;
            let ix =
                indexer::connect().map_err(|e| stop("indexer_unavailable", format!("{e:#}")))?;
            activity::answer(
                &*ix,
                &ctx.net,
                &data,
                &ctx.db_path,
                &activity::Ask {
                    wallets,
                    direction,
                    counterparty,
                    unsynced,
                    since,
                    limit,
                },
            )?
        }
        ReadRequest::Insight { sql } => {
            refresh_chain(ctx);
            query::answer(
                &engine_proto::Query::Sql { sql },
                &ctx.store_path,
                &ctx.db_path,
                ctx.net.chain_id,
            )
            .map_err(refused)?
        }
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
    // The steps run on one network, so a switch never lands between them (D92).
    if (steps.iter()).any(|s| s.request.get("intent").and_then(Value::as_str) == Some("network")) {
        return Err(stop(
            "bad_request",
            "a network change is a request of its own, not a sequence step",
        ));
    }
    // A settings change is never bundled with anything (D135): the user sends it alone.
    if let Some(s) =
        (steps.iter()).find(|s| s.request.get("intent").and_then(Value::as_str) == Some("settings"))
    {
        // Only a known action is echoed: the rest of the request is model text.
        let action = (s.request.get("action").and_then(Value::as_str))
            .filter(|a| matches!(*a, "change_password" | "allow_reads" | "deny_reads"))
            .unwrap_or("settings");
        return Err(stop(
            "bad_request",
            format!(
                "the settings change \"{action}\" can't be a sequence step: send it on its own"
            ),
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

/// A `payee_add` whose address or name is already saved, refused before anything is shown,
/// with the saved payee in `data` so the client can say who it is (D118). A payee removed
/// earlier in the same request doesn't count. `config::preview` refuses the same cases; this
/// only gives them their own code.
fn duplicate_payees(data: &store::Data, req: &DirectoryRequest) -> Result<(), Stop> {
    let mut removed = BTreeSet::new();
    for change in &req.changes {
        match change {
            crate::types::DirectoryChange::PayeeRemove { name } => {
                removed.insert(name.clone());
            }
            crate::types::DirectoryChange::PayeeAdd { name, address, .. } => {
                // Each lookup on its own: a removed payee at this address mustn't hide
                // another saved under this name.
                let kept = |p: &&store::Payee| !removed.contains(&p.name);
                let clash = (data.payee_by_address(*address).filter(kept))
                    .or_else(|| data.payee_by_name(name).filter(kept));
                if let Some(p) = clash {
                    let what = if p.address == *address {
                        format!("{} is already saved as \"{}\"", p.address, p.name)
                    } else {
                        format!("\"{}\" is already saved, for {}", p.name, p.address)
                    };
                    return Err(Stop {
                        code: "duplicate_payee",
                        message: format!(
                            "{what}. Remove it first (payee_remove), or use another name or address"
                        ),
                        data: json!({"name": p.name, "address": p.address.to_string()}),
                    });
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The prompt guard's strikes, kept by the engine so a flag outlives the client (D141). The
/// client decides what is a strike; the engine only counts them. A flag adds warnings in the
/// client and changes nothing the engine decides.
pub mod guard {
    use std::path::Path;

    use anyhow::Result;

    use crate::storage;

    /// Strikes within this many seconds count together.
    pub const WINDOW: u64 = 10 * 60;
    /// Strikes within `WINDOW` that flag the session.
    pub const FLAG_AT: usize = 3;
    /// How long a flag lasts unless cleared with the policy password.
    pub const FLAG_SECS: u64 = 24 * 60 * 60;
    const STRIKES: &str = "guard_strikes";
    const FLAGGED_AT: &str = "guard_flagged_at";

    /// Counts one strike at `now`; true when it flags the session.
    pub fn strike(history: &mut storage::Writer, now: u64) -> Result<bool> {
        let mut at: Vec<u64> = (history.meta(STRIKES)?)
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default();
        at.retain(|t| now.saturating_sub(*t) < WINDOW);
        at.push(now);
        history.set_meta(STRIKES, &serde_json::to_string(&at)?)?;
        let was = history
            .meta(FLAGGED_AT)?
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|t| now.saturating_sub(t) < FLAG_SECS);
        if at.len() >= FLAG_AT && !was {
            history.set_meta(FLAGGED_AT, &now.to_string())?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Whether the session was flagged in the last `FLAG_SECS`. A history that can't be read
    /// reads as not flagged: the flag only adds warnings.
    pub fn flagged(db: &Path, now: u64) -> bool {
        let Ok(r) = storage::Reader::open(db) else {
            return false;
        };
        (r.meta_like(FLAGGED_AT).unwrap_or_default().into_iter())
            .filter(|(k, _)| k == FLAGGED_AT)
            .filter_map(|(_, v)| v.parse::<u64>().ok())
            .any(|t| now.saturating_sub(t) < FLAG_SECS)
    }

    /// Clears the flag and the strikes.
    pub fn unflag(history: &mut storage::Writer) -> Result<()> {
        history.drop_meta(FLAGGED_AT)?;
        history.drop_meta(STRIKES)
    }
}

/// The live mandates (active or paused, with payments left) that pay `payee` on this chain,
/// as a retiring payee waits for them (D140).
pub fn retiring_mandates(
    history: &storage::Writer,
    chain_id: u64,
    payee: Address,
) -> Result<Vec<store::RetiringMandate>> {
    let payee = format!("{payee:#x}");
    let mut out = Vec::new();
    for m in history.mandates(chain_id, None)? {
        if m.payee_address != payee || !matches!(m.status.as_str(), "active" | "paused") {
            continue;
        }
        let paid = history.cycles_paid(chain_id, &m.payer_address, m.mandate_id)?;
        if paid >= m.count {
            continue;
        }
        out.push(store::RetiringMandate {
            chain_id,
            payer: m.payer_address.parse()?,
            id: m.mandate_id,
            paid_at: paid,
            count: m.count,
            stop: m.count - paid > store::RETIRE_WAIT_CYCLES,
        });
    }
    Ok(out)
}

/// The confirm line for a payee that retires once its mandates are done (D140).
fn retiring_line(name: &str, live: &[store::RetiringMandate]) -> String {
    let each: Vec<String> = live
        .iter()
        .map(|m| {
            let left = m.count - m.paid_at;
            if m.stop {
                format!(
                    "mandate #{} has {left} payments left, so it pays once more and the wallet then asks you to cancel it",
                    m.id
                )
            } else {
                format!("mandate #{} pays its last {left} payment(s) first", m.id)
            }
        })
        .collect();
    format!(
        "Retire payee \"{name}\": {}. Until then it is retiring, and paying it by name needs the policy password.",
        each.join("; ")
    )
}

/// Retires each retiring payee whose mandates are done: ended, cancelled, paid in full, or,
/// for one with more than `RETIRE_WAIT_CYCLES` left, paid once more since retiring began (that
/// one is then due for the user's cancel). Drops due cancels whose mandate is no longer live.
/// True when the store changed.
pub fn settle_retiring(
    data: &mut store::Data,
    history: &storage::Writer,
    now: u64,
) -> Result<bool> {
    let live = |chain_id: u64, payer: Address, id: u64| -> Result<Option<u32>> {
        let payer = format!("{payer:#x}");
        let row = (history.mandates(chain_id, Some(&payer))?.into_iter())
            .find(|m| m.mandate_id == id)
            .filter(|m| matches!(m.status.as_str(), "active" | "paused"));
        let Some(m) = row else { return Ok(None) };
        let paid = history.cycles_paid(chain_id, &payer, id)?;
        Ok((paid < m.count).then_some(paid))
    };
    let mut done = Vec::new();
    for p in &data.payees {
        let Some(r) = &p.retiring else { continue };
        let (mut waiting, mut cancels) = (false, Vec::new());
        for m in &r.mandates {
            match live(m.chain_id, m.payer, m.id)? {
                None => {}
                Some(paid) if m.stop && paid > m.paid_at => cancels.push(store::CancelDue {
                    chain_id: m.chain_id,
                    payer: m.payer,
                    id: m.id,
                    payee: p.name.clone(),
                }),
                Some(_) => waiting = true,
            }
        }
        if !waiting {
            done.push((p.name.clone(), cancels));
        }
    }
    let mut changed = !done.is_empty();
    for (name, cancels) in done {
        data.retire(&name, now);
        data.cancel_due.extend(cancels);
    }
    let mut keep = Vec::new();
    for m in std::mem::take(&mut data.cancel_due) {
        if live(m.chain_id, m.payer, m.id)?.is_some() {
            keep.push(m);
        } else {
            changed = true;
        }
    }
    data.cancel_due = keep;
    Ok(changed)
}

/// Shows the proposed changes, asks yes/no, then the policy password when a change loosens
/// policy or adds trust, then saves. Nothing changes before both.
fn apply_config(c: &mut Conn, ctx: &Ctx, re: &str, req: &DirectoryRequest) -> Outcome {
    let mut store = Store::open(&ctx.store_path)?;
    // A payee saved from an ENS name is looked up now, on Sepolia only, and keeps that
    // address (D106). The confirm says how it was resolved.
    let mut ens_lines = Vec::new();
    let mut req = req.clone();
    for change in &mut req.changes {
        if let crate::types::DirectoryChange::PayeeAddEns {
            name,
            ens,
            tx_cap_wei,
            weekly_cap_wei,
            usdc_tx_cap,
            usdc_weekly_cap,
            usdt_tx_cap,
            usdt_weekly_cap,
        } = change
        {
            let r = resolve_ens(&ctx.net, ens, "bad_request")?;
            ens_lines.push(r.line());
            *change = crate::types::DirectoryChange::PayeeAdd {
                name: name.clone(),
                address: r.address,
                tx_cap_wei: *tx_cap_wei,
                weekly_cap_wei: *weekly_cap_wei,
                ens: Some(r.name),
                usdc_tx_cap: *usdc_tx_cap,
                usdc_weekly_cap: *usdc_weekly_cap,
                usdt_tx_cap: *usdt_tx_cap,
                usdt_weekly_cap: *usdt_weekly_cap,
            };
        }
    }
    let req = &req;
    duplicate_payees(&store.data, req)?;
    let (mut new, mut lines, tags, links, removed) =
        config::preview(&store.data, req).map_err(|e| stop("bad_request", format!("{e:#}")))?;
    lines.extend(ens_lines.into_iter().map(|l| (l, false)));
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
    for t in &removed {
        if !tags.contains(t) && !history.tag_exists(t)? {
            return Err(stop("bad_request", format!("there is no tag \"{t}\"")));
        }
    }
    // A removed payee a live mandate still pays is retiring until the mandate is done (D140).
    for change in &req.changes {
        let crate::types::DirectoryChange::PayeeRemove { name } = change else {
            continue;
        };
        let Some(old) = store.data.payee_by_name(name) else {
            continue;
        };
        let live = retiring_mandates(&history, ctx.net.chain_id, old.address)?;
        if live.is_empty() {
            continue;
        }
        if let Some(i) = new.retired.iter().rposition(|r| &r.name == name) {
            new.retired.remove(i);
        }
        let mut kept = old.clone();
        kept.retiring = Some(store::Retiring {
            since: store::now(),
            mandates: live.clone(),
        });
        new.payees.push(kept);
        let text = retiring_line(name, &live);
        if let Some(l) =
            (lines.iter_mut()).find(|l| l.0.starts_with(&format!("Retire payee \"{name}\"")))
        {
            l.0 = text;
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
    for t in &removed {
        history
            .set_tag_active(t, false)
            .map_err(|e| stop("bad_request", format!("{e:#}")))?;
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
/// piled up (`tries`). A right password whose hash is from before the pepper gets a
/// peppered hash in `store.data`, saved with the caller's next `store.save()` (D104).
/// Who asked, when the request is an external agent's (D201): meta 102 `agent`, named by meta 101
/// `mcp:<name>[:<key fingerprint>]`. The wallet writes both itself for a plan from its agent socket
/// (it is the engine's client, as trusted as the prompts it answers), so the pipeline can't hide
/// an agent's plan as typed. Anything malformed still marks the request as an agent's.
pub fn origin_of(meta: &[(u16, String)]) -> Option<String> {
    let get = |id: u16| meta.iter().find(|(k, _)| *k == id).map(|(_, v)| v.as_str());
    if get(102) != Some("agent") {
        return None;
    }
    let mut parts = get(101)
        .and_then(|v| v.strip_prefix("mcp:"))
        .unwrap_or("")
        .split(':');
    let name = parts.next().filter(|n| {
        (1..=32).contains(&n.len())
            && n.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
    });
    let key = parts
        .next()
        .filter(|k| (4..=16).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_hexdigit()));
    Some(match (name, key) {
        (Some(n), Some(k)) => format!("your agent {n} (key {k})"),
        (Some(n), None) => format!("your agent {n}"),
        _ => "an external agent".to_string(),
    })
}

/// What a request marked as an external agent's may be (D221); pipeline D130's `AGENT_INTENTS`.
pub const AGENT_INTENTS: [&str; 8] = [
    "pay",
    "request",
    "recurring",
    "mandate",
    "status",
    "history",
    "activity",
    "rate",
];

/// An agent's request that pays an unsaved address or sets up, changes or funds an ongoing
/// payment needs the policy password, not only the keystore password on the card (D201): the
/// agent wrote both the plan and the words it was checked against.
pub fn agent_password(
    c: &mut Conn,
    re: &str,
    store: &mut Store,
    what: &str,
    details: Vec<String>,
    summary: Option<Box<engine_proto::Card>>,
) -> Result<(), Stop> {
    let Some(origin) = c.origin.clone() else {
        return Ok(());
    };
    policy_password_with(
        c,
        re,
        store,
        &format!(
            "{origin} asks to {what}; a request from an agent needs the policy password for this"
        ),
        details,
        summary,
    )
}

pub fn policy_password(
    c: &mut Conn,
    re: &str,
    store: &mut Store,
    reason: &str,
    details: Vec<String>,
) -> Result<(), Stop> {
    policy_password_with(c, re, store, reason, details, None)
}

/// Asks how to send, before the card (D123), and returns the `code` picked. A one-off pick
/// needs no password; one to remember is saved by `save` once the policy password is right,
/// like `batch mode` (D47).
pub fn choose_mode(
    c: &mut Conn,
    re: &str,
    store: &mut Store,
    (title, options): (&str, Vec<engine_proto::ModeOption>),
    saved: Option<String>,
    save: impl FnOnce(&str) -> anyhow::Result<()>,
) -> Result<String, Stop> {
    let prompt = Prompt::Mode {
        title: title.into(),
        options: options.clone(),
        saved: saved.clone(),
    };
    let (choice, remember) = match c.ask(re, prompt)? {
        Answer::Choice { choice, remember } => (choice, remember),
        _ => return Err(stop("declined", "the user cancelled")),
    };
    let Some(o) = options.iter().find(|o| o.code == choice) else {
        return Err(stop(
            "bad_request",
            format!("{choice:?} is not one of the choices"),
        ));
    };
    if remember && saved.as_deref() != Some(choice.as_str()) {
        let reason = format!("save the default: {}", title.to_lowercase());
        policy_password(
            c,
            re,
            store,
            &reason,
            vec![o.label.clone(), o.example.clone()],
        )?;
        save(&choice)?;
        store.save()?;
    }
    Ok(choice)
}

/// `policy_password`, with the payment the password unlocks shown beside it (D117).
pub fn policy_password_with(
    c: &mut Conn,
    re: &str,
    store: &mut Store,
    reason: &str,
    details: Vec<String>,
    summary: Option<Box<engine_proto::Card>>,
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
            summary: summary.clone(),
        };
        match c.ask(re, prompt)? {
            Answer::Secret { secret } => {
                let secret = Zeroizing::new(secret);
                match password::verify(&path, &phc, &secret)? {
                    password::Verified::Right => return tries::right(&path, "policy"),
                    password::Verified::Legacy => {
                        store.data.password_hash = Some(password::hash(&path, &secret)?);
                        return tries::right(&path, "policy");
                    }
                    password::Verified::Wrong => {}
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
            if secret.chars().count() < password::MIN_LEN {
                return Err(stop(
                    "weak_password",
                    format!("use at least {} characters", password::MIN_LEN),
                ));
            }
            store.data.password_hash = Some(password::hash(store.path(), &secret)?);
            Ok(())
        }
        _ => Err(stop("declined", "no password was chosen")),
    }
}

/// `tx_control` (D135): `clear_pending` on the active network; `speed_up` and `cancel` of
/// a hash, or of the pending payment the user picks for `"stuck"`, on the payment's own
/// network. `ctx` is the daemon's shared context.
fn tx_control(c: &mut Conn, ctx: &Ctx, re: &str, action: &str, target: Option<&str>) -> Outcome {
    let mut store = Store::open(&ctx.store_path)?;
    let hash = match target {
        None => return clear_pending(c, &ctx.request()?, re, &mut store),
        Some("stuck") => watch::pick_stuck(c, ctx, re, &store)?,
        Some(h) => h.to_string(),
    };
    watch::by_hash(c, ctx, re, &store, &hash, action == "cancel")
}

/// `deposit` (D135): fund, withdraw from or rotate the executor of the payer's
/// RecurringPayer, on one card (D87, D88).
fn manage_deposit(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    payer: &str,
    action: &str,
    (deposit, gas, amount, sweep_gas): (Option<String>, Option<String>, Option<String>, bool),
) -> Outcome {
    let eth = |s: Option<String>, what: &str| -> Result<alloy_primitives::U256, Stop> {
        s.map_or(Ok(alloy_primitives::U256::ZERO), |s| {
            input::eth(&s).map_err(|e| stop("bad_request", format!("{what}: {e:#}")))
        })
    };
    let op = match action {
        "fund" => autopay::Op::Fund {
            deposit: eth(deposit, "deposit")?,
            gas: eth(gas, "gas")?,
        },
        "withdraw" => autopay::Op::Withdraw {
            amount: match amount.as_deref() {
                None | Some("all") => None,
                Some(_) => Some(eth(amount, "amount")?),
            },
            sweep_gas,
        },
        _ => autopay::Op::Rotate,
    };
    let mut store = Store::open(&ctx.store_path)?;
    autopay::manage(c, ctx, re, &mut store, payer, op)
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
    match settle_retiring(&mut store.data, history, store::now()) {
        Ok(true) => store.save()?,
        Ok(false) => {}
        Err(e) => eprintln!("retiring payees: {e:#}"),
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
/// `name` as a new wallet's name: valid, free, and room for one more (BUG-09).
pub(crate) fn new_wallet_name(store: &Store, name: &str) -> Result<String, Stop> {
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
    Ok(name)
}

pub(crate) fn add_payer(
    c: &mut Conn,
    re: &str,
    store: &mut Store,
    name: &str,
    keystore: &Value,
) -> Result<Payer, Stop> {
    let name = new_wallet_name(store, name)?;
    let bytes = serde_json::to_vec(keystore).map_err(anyhow::Error::from)?;
    if bytes.len() > MAX_KEYSTORE {
        return Err(stop(
            "bad_request",
            format!("a keystore is at most {MAX_KEYSTORE} bytes"),
        ));
    }
    let mut address = None;
    let mut bytes = bytes;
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
                // The engine's copy is kept at the standard scrypt cost from the start (D225);
                // the user's own file is left as it is.
                if sign::is_weak(&bytes) {
                    bytes = sign::strengthen(&key, &secret)
                        .map_err(|e| stop("bad_request", format!("{e:#}")))?;
                }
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
    set_aside_orphan(store, &path, &name)?;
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
        locked: false,
        ledger: None,
    };
    store.data.payers.push(payer.clone());
    store.data.validate()?;
    Ok(payer)
}

/// A keystore copy no saved wallet uses (left by a reset of the engine's data) is renamed to
/// `<name>.orphan-<unix time>`, so the name can be added again; nothing is deleted. A copy a
/// saved wallet uses is never touched (D211).
fn set_aside_orphan(store: &Store, path: &std::path::Path, name: &str) -> Result<(), Stop> {
    let existing = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(anyhow::Error::from(err).into()),
    };
    for payer in &store.data.payers {
        let saved = path.with_file_name(&payer.account);
        match std::fs::metadata(&saved) {
            Ok(metadata)
                if (metadata.dev(), metadata.ino()) == (existing.dev(), existing.ino()) =>
            {
                return Ok(());
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(anyhow::Error::from(err).into()),
        }
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let aside = path.with_file_name(format!("{name}.orphan-{secs}"));
    std::fs::rename(path, &aside)
        .with_context(|| format!("moving the old {} aside", path.display()))?;
    eprintln!(
        "keystore {} belonged to no wallet; kept as {}",
        path.display(),
        aside.display()
    );
    Ok(())
}

#[cfg(test)]
mod duplicate_tests {
    use super::*;
    use crate::store::{Data, Payee};
    use crate::types::DirectoryChange;

    // regression: policy-engine D211
    #[test]
    fn an_orphaned_keystore_is_set_aside_and_a_used_one_is_kept() {
        let dir = std::env::temp_dir().join(format!("pe-orphan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = Store::open(&dir.join("store.json")).unwrap();
        let path = dir.join("savings");
        std::fs::write(&path, b"old").unwrap();
        store.data.payers.push(Payer {
            name: "savings".into(),
            address: Address::repeat_byte(9),
            account: "savings".into(),
            locked: false,
            ledger: None,
        });
        set_aside_orphan(&store, &path, "savings").unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"old",
            "a saved wallet's keystore stays"
        );
        store.data.payers.clear();
        set_aside_orphan(&store, &path, "savings").unwrap();
        assert!(!path.exists(), "the name is free again");
        let kept: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.starts_with("savings.orphan-"))
            .collect();
        assert_eq!(kept.len(), 1, "the old copy is kept, not deleted");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // regression: PR #124
    #[test]
    fn orphan_recovery_keeps_a_saved_keystore_reached_under_another_name() {
        let dir = std::env::temp_dir().join(format!("pe-orphan-alias-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = Store::open(&dir.join("store.json")).unwrap();
        let original = dir.join("savings");
        let alias = dir.join("other-name");
        std::fs::write(&original, b"wallet data").unwrap();
        // Hard links exercise device/inode matching on case-sensitive filesystems too.
        std::fs::hard_link(&original, &alias).unwrap();
        store.data.payers.push(Payer {
            name: "savings".into(),
            address: Address::repeat_byte(9),
            account: "savings".into(),
            locked: false,
            ledger: None,
        });
        set_aside_orphan(&store, &alias, "other-name").unwrap();
        assert_eq!(std::fs::read(&alias).unwrap(), b"wallet data");
        assert_eq!(std::fs::read(&original).unwrap(), b"wallet data");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn add(name: &str, byte: u8) -> DirectoryChange {
        DirectoryChange::PayeeAdd {
            name: name.into(),
            address: Address::repeat_byte(byte),
            tx_cap_wei: None,
            weekly_cap_wei: None,
            ens: None,
            usdc_tx_cap: None,
            usdc_weekly_cap: None,
            usdt_tx_cap: None,
            usdt_weekly_cap: None,
        }
    }

    #[test]
    fn a_saved_address_or_name_is_its_own_refusal() {
        let mut d = Data::default();
        d.add_payee(Payee {
            name: "bob".into(),
            address: Address::repeat_byte(2),
            tx_cap_wei: None,
            weekly_cap_wei: None,
            ens: None,
            token_caps: Default::default(),
            retiring: None,
        })
        .unwrap();
        let check = |changes| duplicate_payees(&d, &DirectoryRequest { changes });
        let e = check(vec![add("alice", 2)]).unwrap_err();
        assert_eq!(e.code, "duplicate_payee");
        assert!(
            e.message.contains("already saved as \"bob\""),
            "{}",
            e.message
        );
        assert_eq!(e.data["name"], "bob");
        let e = check(vec![add("bob", 3)]).unwrap_err();
        assert!(
            e.message.contains("\"bob\" is already saved"),
            "{}",
            e.message
        );
        assert!(check(vec![add("alice", 3)]).is_ok());
        // Removed first in the same request: no clash.
        let again = vec![
            DirectoryChange::PayeeRemove { name: "bob".into() },
            add("bob", 2),
        ];
        assert!(check(again).is_ok());
        // bob's address freed, but the name belongs to carol: still her clash.
        d.add_payee(Payee {
            name: "carol".into(),
            address: Address::repeat_byte(4),
            tx_cap_wei: None,
            weekly_cap_wei: None,
            ens: None,
            token_caps: Default::default(),
            retiring: None,
        })
        .unwrap();
        let changes = vec![
            DirectoryChange::PayeeRemove { name: "bob".into() },
            add("carol", 2),
        ];
        let e = duplicate_payees(&d, &DirectoryRequest { changes }).unwrap_err();
        assert_eq!(e.data["name"], "carol");
    }
}

#[cfg(test)]
mod origin_tests {
    use super::origin_of;

    fn m(v: &[(u16, &str)]) -> Vec<(u16, String)> {
        v.iter().map(|(k, s)| (*k, s.to_string())).collect()
    }

    // regression: D201 H1
    #[test]
    fn an_agents_request_is_named_from_its_meta() {
        assert_eq!(origin_of(&m(&[(102, "typed"), (101, "mcp:x")])), None);
        assert_eq!(origin_of(&m(&[])), None);
        assert_eq!(
            origin_of(&m(&[(102, "agent"), (101, "mcp:claude-code:1a2b3c4d")])).as_deref(),
            Some("your agent claude-code (key 1a2b3c4d)")
        );
        assert_eq!(
            origin_of(&m(&[(102, "agent"), (101, "mcp:codex")])).as_deref(),
            Some("your agent codex")
        );
        // A name the wallet would never write still marks it as an agent's, never as typed.
        for bad in ["mcp:Evil Name", "openrouter:model", "mcp:a:not-hex!"] {
            let got = origin_of(&m(&[(102, "agent"), (101, bad)])).unwrap();
            assert!(
                got == "an external agent" || got == "your agent a",
                "{bad}: {got}"
            );
        }
    }
}
