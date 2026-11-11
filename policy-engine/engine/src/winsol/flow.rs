//! One request the extension asked the engine to review (`review`, PROTOCOL.md 2.2).
//!
//! The order is `policy-engine run`'s, with the extension standing in for the terminal:
//! parse → resolve → Cedar (over-cap: `password.request`) → preflight → build unsigned
//! transactions → `approval.request` → check every signed transaction → write-ahead →
//! `cast publish` → `tx.result` per transaction.

use std::collections::VecDeque;
use std::fmt::Display;
use std::path::Path;

use alloy_primitives::U256;
use serde_json::{Value, json};

use crate::input::parse;
use crate::store::{self, Payer, Store};
use crate::types::{CapKind, Network, Preflight, Request, ResolvedTx};
use crate::{caps, cast, password, policy, resolve, spool, storage};

use super::conn::{Conn, Decision, Incoming, Msg, Secret};
use super::verify;

/// How long the extension has to approve. PROTOCOL.md 2.4 caps it at 600 seconds.
const APPROVAL_SECS: u64 = 300;
/// Three wrong tries and the request stops, like the terminal's password prompt.
const PASSWORD_TRIES: u32 = 3;
/// Receipt polls: 120 × 250 ms (30 s) after publishing, which covers two Sepolia blocks.
const RECEIPT_TRIES: u32 = 120;

/// The paths one `serve` process uses.
pub struct Ctx<'a> {
    pub net: &'a Network,
    pub spool: &'a Path,
    pub store_path: &'a Path,
    pub db_path: &'a Path,
}

/// A stop with the protocol code the extension turns into its own words.
#[derive(Debug)]
pub struct Stopped {
    pub code: &'static str,
    pub why: String,
}

impl Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.why, self.code)
    }
}

fn stop(code: &'static str, why: impl Display) -> Stopped {
    Stopped {
        code,
        why: why.to_string(),
    }
}

/// What happened to the request, for filing it into `done/`, `rejected/` or leaving it in
/// `processing/`.
enum Filed {
    /// Every transaction the extension signed reached the chain.
    Sent,
    /// Nothing reached the chain: the payments are settled as not paid.
    NothingSent,
    /// At least one transaction may have gone out. The ledger keeps counting it and the
    /// request stays in `processing/` until its outcome is known.
    Unknown,
}

/// Answers `review`. Errors are reported as `request.error`; the connection stays open.
pub fn review(conn: &mut Conn, ctx: &Ctx, id: &str, pending: &mut VecDeque<String>) {
    let claimed = match spool::claim_named(ctx.spool, id) {
        Ok(Some(c)) => c,
        Ok(None) => {
            report(
                conn,
                id,
                stop("unknown_request", "the spool has no such request"),
            );
            return;
        }
        Err(e) => {
            report(conn, id, stop("bad_request", e));
            return;
        }
    };
    eprintln!("request {id}: claimed {}", claimed.path.display());
    match handle(conn, ctx, id, &claimed.bytes, &claimed.sha256, pending) {
        Ok(Filed::Unknown) => eprintln!(
            "request {id}: left in {} because an outcome is unknown",
            claimed.path.display()
        ),
        Ok(filed) => {
            let folder = match filed {
                Filed::Sent => "done",
                Filed::NothingSent => "rejected",
                Filed::Unknown => unreachable!("handled above"),
            };
            match spool::finish(&claimed.path, folder) {
                Ok(to) => eprintln!("request {id}: filed in {}", to.display()),
                Err(e) => eprintln!("request {id}: could not file the request: {e:#}"),
            }
        }
        Err(e) => {
            report(conn, id, e);
            // A request that stopped before anything was signed belongs in `rejected/`; a
            // send whose outcome is unknown stays in `processing/` next to its pending rows.
            if let Err(err) = spool::finish(&claimed.path, "rejected") {
                eprintln!("request {id}: could not file the request: {err:#}");
            }
        }
    }
}

fn report(conn: &mut Conn, id: &str, e: Stopped) {
    eprintln!("request {id} stopped: {e}");
    if let Err(err) = conn.request_error(id, e.code) {
        eprintln!("request {id}: could not tell the extension: {err:#}");
    }
}

fn handle(
    conn: &mut Conn,
    ctx: &Ctx,
    id: &str,
    bytes: &[u8],
    sha256: &str,
    pending: &mut VecDeque<String>,
) -> std::result::Result<Filed, Stopped> {
    let text = std::str::from_utf8(bytes).map_err(|e| stop("bad_request", e))?;
    let req = match parse(text).map_err(|e| stop("bad_request", e))? {
        Request::Pay(r) => r,
        Request::Recurring(_) => {
            return Err(stop(
                "unsupported_intent",
                "recurring requests run with `policy-engine batch`, not the extension",
            ));
        }
        Request::Config(_) => {
            return Err(stop(
                "unsupported_intent",
                "config requests are approved with `policy-engine next`, not the extension",
            ));
        }
    };
    // Holds the store's lock for this request only, so `serve` never blocks `log`.
    let mut store = Store::open(ctx.store_path).map_err(|e| stop("engine_error", e))?;
    store.request = Some(sha256.to_string());
    let payer = store.data.payer(&req.payer).cloned().ok_or_else(|| {
        stop(
            "unknown_payer",
            format!(
                "unknown wallet \"{}\": add it with `policy-engine payer add`",
                req.payer
            ),
        )
    })?;

    let mut txs = resolve_all(&req, &payer, &store, ctx.net)?;
    let _ = conn.status(true, ctx.net.name);
    override_caps(conn, ctx, id, &store, &mut txs, pending)?;

    let pres = preflight(&txs, ctx.net)?;
    let built = build_unsigned(&txs, &pres, ctx.net, payer.address)?;

    let msg_id = send_approval(conn, ctx, id, &payer, &txs, &pres, &built)?;
    let signed = wait_approval(conn, id, &msg_id, &built, pending)?;

    for (i, raw) in signed.iter().enumerate() {
        if let Err(e) = verify::check(&built[i].unsigned, raw, payer.address) {
            // Nothing is published: the extension signed something else.
            for tx in &built {
                let _ = conn.tx_result(id, &tx.id, "failed", None);
            }
            return Err(stop("signature_mismatch", e));
        }
    }

    publish(
        conn, ctx, id, &mut store, &payer, &txs, &pres, &built, &signed,
    )
}

/// One `ResolvedTx` per payment. The terminal offers to add an unknown name or address;
/// the extension has no message that carries a new address, so a name must already be saved
/// and a bare address becomes a one-off payee with no cap.
fn resolve_all(
    req: &crate::types::PayRequest,
    payer: &Payer,
    store: &Store,
    net: &Network,
) -> std::result::Result<Vec<ResolvedTx>, Stopped> {
    let mut txs: Vec<ResolvedTx> = Vec::with_capacity(req.payments.len());
    for p in &req.payments {
        let (address, saved) = match resolve::lookup(&p.payee, &store.data) {
            resolve::Lookup::Saved(p) => (p.address, Some(p)),
            resolve::Lookup::UnknownName(name) => {
                return Err(stop(
                    "unknown_payee",
                    format!(
                        "\"{name}\" is not in the payee list; add it with `policy-engine payee add`"
                    ),
                ));
            }
            resolve::Lookup::UnknownAddress(a) => (a, None),
        };
        if let Some(first) = txs.iter().find(|t| t.payee_address == address) {
            return Err(stop(
                "duplicate_payee",
                format!(
                    "{address} appears twice in this request (also as {})",
                    first.payee_name.as_deref().unwrap_or("a one-off payee")
                ),
            ));
        }
        txs.push(resolve::build(
            payer,
            address,
            saved.as_ref(),
            p.amount_wei,
            &store.data,
            net.chain_id,
            store::now(),
        ));
    }
    Ok(txs)
}

/// Cedar per payment. An over-cap payment asks the extension for the policy password and
/// stops the request after three wrong tries.
fn override_caps(
    conn: &mut Conn,
    _ctx: &Ctx,
    id: &str,
    store: &Store,
    txs: &mut [ResolvedTx],
    pending: &mut VecDeque<String>,
) -> std::result::Result<(), Stopped> {
    let mut over = Vec::new();
    for (i, tx) in txs.iter().enumerate() {
        if !policy::allows(tx, false).map_err(|e| stop("policy_denied", e))? {
            let breaches = caps::breaches(tx);
            if breaches.is_empty() {
                return Err(stop(
                    "policy_denied",
                    format!("the policy denied the payment to {}", tx.payee_address),
                ));
            }
            over.push(i);
        }
    }
    if over.is_empty() {
        return Ok(());
    }
    let Some(phc) = store.data.password_hash.as_deref() else {
        return Err(stop(
            "no_password",
            "a payment is over its cap and no policy password is set",
        ));
    };
    let breaches: Vec<Value> = over
        .iter()
        .flat_map(|&i| {
            let payee = txs[i].payee_address;
            caps::breaches(&txs[i]).into_iter().map(move |b| {
                json!({
                    "payee_address": payee,
                    "cap": cap_name(b.kind),
                    "over_wei": b.attempted_wei.saturating_sub(b.cap_wei).to_string(),
                })
            })
        })
        .collect();

    for _ in 0..PASSWORD_TRIES {
        let re = conn
            .password_request(id, &breaches)
            .map_err(|e| stop("engine_error", e))?;
        match wait_password(conn, id, &re, pending)? {
            None => return Err(stop("cancelled", "the user cancelled the cap override")),
            Some(pw) if password::verify(phc, &pw) => {
                for &i in &over {
                    if !policy::allows(&txs[i], true).map_err(|e| stop("policy_denied", e))? {
                        return Err(stop(
                            "policy_denied",
                            format!(
                                "the payment to {} is denied even with the password",
                                txs[i].payee_address
                            ),
                        ));
                    }
                    txs[i].cap_breaches = caps::breaches(&txs[i]);
                }
                return Ok(());
            }
            Some(_) => eprintln!("request {id}: wrong policy password"),
        }
    }
    Err(stop("wrong_password", "three wrong policy passwords"))
}

fn cap_name(kind: CapKind) -> &'static str {
    match kind {
        CapKind::PerTx => "tx",
        CapKind::Weekly => "weekly",
    }
}

fn wait_password(
    conn: &mut Conn,
    request: &str,
    re: &str,
    pending: &mut VecDeque<String>,
) -> std::result::Result<Option<String>, Stopped> {
    loop {
        let msg = match conn.read_message().map_err(|e| {
            stop(
                "expired",
                format!("lost the connection while asking for the policy password: {e}"),
            )
        })? {
            Incoming::Msg(msg) => msg,
            // One unusable message is not an answer; the prompt stays open.
            Incoming::Bad { why, .. } => {
                eprintln!("request {request}: ignoring an unusable message: {why}");
                continue;
            }
        };
        match msg {
            Msg::Password {
                re: r,
                request: q,
                secret,
                ..
            } if r == re && q == request => {
                return Ok(match secret {
                    Secret::Password(p) => Some(p),
                    Secret::Cancelled => None,
                });
            }
            Msg::Review { request: other, .. } => queue(pending, request, other),
            _ => {}
        }
    }
}

/// A review that arrives while another runs waits its turn: one request at a time. One
/// already queued, or the running one again, is not queued twice; a second claim would only
/// fail with `unknown_request`.
pub fn queue(pending: &mut VecDeque<String>, current: &str, other: String) {
    if other == current || pending.contains(&other) {
        eprintln!("request {current}: review of {other} is already running or queued");
    } else {
        eprintln!("request {current}: queuing review of {other} while busy");
        pending.push_back(other);
    }
}

fn preflight(txs: &[ResolvedTx], net: &Network) -> std::result::Result<Vec<Preflight>, Stopped> {
    txs.iter()
        .map(|t| cast::preflight(t, net).map_err(|e| stop("preflight_failed", e)))
        .collect()
}

struct Built {
    id: String,
    unsigned: String,
    nonce: u64,
}

/// The unsigned transactions, one plain transfer per payment, so every entry is
/// `kind: "transfer"` and the extension can decode it fully.
fn build_unsigned(
    txs: &[ResolvedTx],
    pres: &[Preflight],
    net: &Network,
    payer: alloy_primitives::Address,
) -> std::result::Result<Vec<Built>, Stopped> {
    let first = cast::nonce(net, payer).map_err(|e| stop("engine_error", e))?;
    let tip =
        cast::priority_fee(net, pres[0].gas_price_wei).map_err(|e| stop("engine_error", e))?;
    let mut built = Vec::with_capacity(txs.len());
    for (i, (tx, pre)) in txs.iter().zip(pres).enumerate() {
        let nonce = first
            .checked_add(i as u64)
            .ok_or_else(|| stop("engine_error", "nonce overflow"))?;
        let unsigned =
            cast::mktx_unsigned(net, tx, pre, nonce, tip).map_err(|e| stop("engine_error", e))?;
        built.push(Built {
            id: format!("T{}", i + 1),
            unsigned,
            nonce,
        });
    }
    Ok(built)
}

fn payment(tx: &ResolvedTx, overridden: bool) -> Value {
    let mut p = json!({
        "payee_address": tx.payee_address,
        "amount_wei": tx.amount_wei.to_string(),
        "known": tx.payee_known,
        // The request came from the pipeline, whose text is LLM-shaped and untrusted:
        // WinSol asks the user to type the payee's last six hex characters for every one.
        "untrusted_source": true,
        "week_total_wei": tx.week_total_wei.to_string(),
        "overridden": overridden,
    });
    if let Some(name) = &tx.payee_name {
        p["payee_name"] = Value::from(name.clone());
    }
    if let Some(cap) = tx.tx_cap_wei {
        p["tx_cap_wei"] = Value::from(cap.to_string());
    }
    if let Some(cap) = tx.weekly_cap_wei {
        p["weekly_cap_wei"] = Value::from(cap.to_string());
    }
    p
}

fn send_approval(
    conn: &mut Conn,
    ctx: &Ctx,
    id: &str,
    payer: &Payer,
    txs: &[ResolvedTx],
    pres: &[Preflight],
    built: &[Built],
) -> std::result::Result<String, Stopped> {
    let balance = pres
        .iter()
        .map(|p| p.balance_wei)
        .min()
        .unwrap_or(U256::ZERO);
    let created = store::now();
    let entries: Vec<Value> = txs
        .iter()
        .zip(built)
        .map(|(tx, b)| {
            json!({
                "tx": b.id,
                "unsigned": b.unsigned,
                "kind": "transfer",
                "payments": [payment(tx, !tx.cap_breaches.is_empty())],
            })
        })
        .collect();
    let body = json!({
        "created_at": created,
        "expires_at": created + APPROVAL_SECS,
        "network": { "name": ctx.net.name, "chain_id": ctx.net.chain_id },
        "payer": { "name": payer.name, "address": payer.address },
        "balance_wei": balance.to_string(),
        "txs": entries,
    });
    // The bridge refuses an engine line over `MAX_LINE` (it must fit Chrome's 1 MiB frame
    // once forwarded), so a request with too many payments stops here, cleanly, with a code
    // the extension knows. 256 bytes covers the type, id and request fields added next.
    let size = serde_json::to_vec(&body).map_or(usize::MAX, |b| b.len());
    if size + 256 > super::conn::MAX_LINE {
        return Err(stop(
            "too_large",
            format!(
                "the approval for {} payments is {size} bytes, over the bridge's line limit",
                built.len()
            ),
        ));
    }
    let msg_id = conn
        .approval_request(id, body)
        .map_err(|e| stop("engine_error", e))?;
    eprintln!(
        "request {id}: approval requested for {} payment(s) totalling {} wei; waiting for the extension",
        built.len(),
        total(txs)
    );
    Ok(msg_id)
}

/// Waits for `approval.result`, in the order `built` lists the transactions.
fn wait_approval(
    conn: &mut Conn,
    request: &str,
    re: &str,
    built: &[Built],
    pending: &mut VecDeque<String>,
) -> std::result::Result<Vec<String>, Stopped> {
    loop {
        let msg = match conn.read_message().map_err(|e| {
            stop(
                "expired",
                format!("lost the connection while waiting for approval: {e}"),
            )
        })? {
            Incoming::Msg(msg) => msg,
            // An unusable answer changes nothing; the card is still the outstanding question.
            Incoming::Bad { why, .. } => {
                eprintln!("request {request}: ignoring an unusable message: {why}");
                continue;
            }
        };
        match msg {
            Msg::Approval {
                re: r,
                request: q,
                decision,
                signed,
                ..
            } if r == re && q == request => {
                if decision == Decision::Reject {
                    return Err(stop("rejected", "the user rejected the request"));
                }
                let mut raws = Vec::with_capacity(built.len());
                for b in built {
                    let found: Vec<&str> = signed
                        .iter()
                        .filter(|s| s.tx == b.id)
                        .map(|s| s.raw.as_str())
                        .collect();
                    match found.as_slice() {
                        [raw] => raws.push((*raw).to_string()),
                        [] => {
                            return Err(stop(
                                "signature_mismatch",
                                format!("the extension signed no transaction for {}", b.id),
                            ));
                        }
                        _ => {
                            return Err(stop(
                                "signature_mismatch",
                                format!("the extension signed {} twice", b.id),
                            ));
                        }
                    }
                }
                if signed.len() != built.len() {
                    return Err(stop(
                        "signature_mismatch",
                        format!(
                            "the extension returned {} signatures for {} transactions",
                            signed.len(),
                            built.len()
                        ),
                    ));
                }
                return Ok(raws);
            }
            Msg::Review { request: other, .. } => queue(pending, request, other),
            _ => {}
        }
    }
}

/// Records every payment pending before anything is broadcast, publishes each signed
/// transaction, waits for its receipt and reports it.
#[allow(clippy::too_many_arguments)]
fn publish(
    conn: &mut Conn,
    ctx: &Ctx,
    id: &str,
    store: &mut Store,
    payer: &Payer,
    txs: &[ResolvedTx],
    pres: &[Preflight],
    built: &[Built],
    raws: &[String],
) -> std::result::Result<Filed, Stopped> {
    let mut history = storage::Writer::open(ctx.db_path).map_err(|e| stop("engine_error", e))?;
    history
        .import_legacy(&store.data.ledger)
        .map_err(|e| stop("engine_error", e))?;
    let run = storage::run_id();
    let tags = vec![storage::DEFAULT_TAG.to_string()];
    // Under the `pe` wrapper USER is `policy-engine`; SUDO_USER is the human (D67).
    let approver = std::env::var("SUDO_USER")
        .or_else(|_| std::env::var("USER"))
        .ok();
    let payee_name_source = match (&txs[0].payee_name, txs[0].payee_known) {
        (Some(_), true) => Some("saved_payee"),
        (Some(_), false) => Some("user_typed"),
        (None, _) => None,
    };

    let mut rows = Vec::with_capacity(txs.len());
    let filename = format!("{id}.json");
    for tx in txs {
        let row = storage::NewTx {
            run_id: &run,
            input_filename: Some(&filename),
            input_filetype: Some("json"),
            chain_id: ctx.net.chain_id,
            network_name: ctx.net.name,
            payer_wallet_name: &payer.name,
            payer_address: payer.address,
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
            week_total_before_wei: tx.week_total_wei.saturating_sub(tx.amount_wei),
            policy_version: storage::POLICY_VERSION,
            approver: approver.as_deref(),
            tags: &tags,
        };
        rows.push(history.reserve(&row).map_err(|e| stop("engine_error", e))?);
    }
    // Write-ahead in the config ledger too: pay/sent/reverted, exactly like `run`.
    let mut entries = Vec::with_capacity(txs.len());
    for tx in txs {
        entries.push(
            store
                .reserve(tx, ctx.net.chain_id)
                .map_err(|e| stop("engine_error", e))?,
        );
    }

    let mut published = 0;
    let mut unknown = false;
    for (i, raw) in raws.iter().enumerate() {
        let hash = match cast::publish(ctx.net, raw) {
            Ok(h) => h,
            Err(e) => {
                // `cast publish` can fail before or after the node took the transaction.
                // Asking for our own hash tells the two apart; if the node cannot be asked,
                // the outcome is unknown, which must never free the cap.
                match cast::raw_tx_hash(raw)
                    .and_then(|h| cast::knows_tx(ctx.net, &h).map(|k| (h, k)))
                {
                    Ok((hash, true)) => {
                        unknown = true;
                        eprintln!(
                            "request {id}: {} may have gone out ({e:#}); the node knows {hash}, so its outcome is unknown",
                            built[i].id
                        );
                        let _ = conn.tx_result(id, &built[i].id, "unknown", Some(&hash));
                    }
                    Ok((_, false)) => {
                        history
                            .abandon(&rows[i])
                            .map_err(|e| stop("engine_error", e))?;
                        store
                            .settle_not_paid(entries[i])
                            .map_err(|e| stop("engine_error", e))?;
                        eprintln!(
                            "request {id}: {} was refused by the node (nonce {}); settled as not paid",
                            built[i].id, built[i].nonce
                        );
                        let _ = conn.tx_result(id, &built[i].id, "failed", None);
                    }
                    Err(why) => {
                        unknown = true;
                        eprintln!(
                            "request {id}: {} could not be checked after a failed broadcast ({why:#}); its outcome is unknown",
                            built[i].id
                        );
                        let _ = conn.tx_result(id, &built[i].id, "unknown", None);
                    }
                }
                continue;
            }
        };
        published += 1;
        match cast::wait_receipt(ctx.net, &hash, RECEIPT_TRIES) {
            Ok(receipt) => {
                let status = if receipt.success { "sent" } else { "reverted" };
                if let Err(e) = history.settle(
                    &rows[i],
                    &receipt,
                    Some(pres[i].gas_units),
                    Some(pres[i].gas_price_wei),
                ) {
                    eprintln!(
                        "request {id}: sent {}, but its history row failed: {e:#}",
                        receipt.tx_hash
                    );
                }
                store
                    .settle(entries[i], &receipt)
                    .map_err(|e| stop("engine_error", e))?;
                let _ = conn.tx_result(id, &built[i].id, status, Some(&receipt.tx_hash));
                eprintln!(
                    "request {id}: {} {} in block {} (tx {})",
                    built[i].id,
                    if receipt.success { "sent" } else { "reverted" },
                    receipt.block,
                    receipt.tx_hash
                );
            }
            Err(e) => {
                // Left pending on purpose: an unknown outcome must never under-count.
                unknown = true;
                eprintln!("request {id}: {} outcome unknown: {e:#}", built[i].id);
                let _ = conn.tx_result(id, &built[i].id, "unknown", Some(&hash));
            }
        }
    }
    Ok(if unknown {
        Filed::Unknown
    } else if published == 0 {
        Filed::NothingSent
    } else {
        Filed::Sent
    })
}

/// Total for a batch of payments, used in the log line.
fn total(txs: &[ResolvedTx]) -> U256 {
    txs.iter()
        .fold(U256::ZERO, |a, t| a.saturating_add(t.amount_wei))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_review_is_queued_once() {
        let mut q = VecDeque::new();
        queue(&mut q, "r-1", "r-2".into());
        queue(&mut q, "r-1", "r-2".into());
        queue(&mut q, "r-1", "r-1".into());
        queue(&mut q, "r-1", "r-3".into());
        assert_eq!(q, ["r-2", "r-3"]);
    }

    #[test]
    fn totals_add_up() {
        let mut a = crate::policy::tests::tx(1, 1, None, None);
        let mut b = crate::policy::tests::tx(2, 2, None, None);
        b.payee_address = alloy_primitives::Address::repeat_byte(3);
        a.payee_address = alloy_primitives::Address::repeat_byte(2);
        assert_eq!(total(&[a, b]), U256::from(3_000_000_000u64));
    }
}
