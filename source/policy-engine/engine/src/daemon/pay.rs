//! f03_engine_refactor. A `pay` request over the socket (D72), with the client answering
//! the prompts:
//! resolve → Cedar (over a cap: the policy password) → preflight → unsigned transactions →
//! approval card (the keystore password approves and signs) → write-ahead → `cast publish`
//! → receipts. Adapted from WinSol's `review` flow, which signed in the extension.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use alloy_primitives::U256;
use anyhow::anyhow;
use engine_proto::{Answer, Attachment, Card, CardPayment, CardToken, Prompt, TagEdit};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::input::fmt_eth;
use crate::store::{self, Payer, Store};
use crate::types::{Asset, Network, PayRequest, Preflight, ResolvedTx};
use crate::{caps, cast, policy, resolve, storage};

use super::conn::{Conn, Outcome, Stop, stop};
use super::{Ctx, batch, policy_password_with, sign, simulate, tags, tries, watch};

/// Three wrong keystore passwords and the request is declined, like cast's prompt.
const KEYSTORE_TRIES: u32 = 3;
/// Receipt polls: 120 × 250 ms (30 s) after publishing, which covers two Sepolia blocks.
pub const RECEIPT_TRIES: u32 = 120;

pub fn run(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    req: PayRequest,
    sha256: String,
    run: &str,
    attachments: &[Attachment],
) -> Outcome {
    // Holds the store's lock for this request only; queries read without it.
    let mut store = Store::open(&ctx.store_path)?;
    store.request = Some(sha256);
    let payer = store.data.payer(&req.payer).cloned().ok_or_else(|| {
        stop(
            "unknown_payer",
            format!("no wallet called \"{}\"; add one first", req.payer),
        )
    })?;

    let mut history = storage::Writer::open(&ctx.db_path)?;
    let files = check_files(attachments)?;

    let (mut txs, ens_lines, retiring) = resolve_all(&req, &payer, &store, &ctx.net)?;
    // A locked wallet pays nothing (D226): the policy says so, and the decision is recorded.
    if payer.locked {
        let locked = policy::Facts {
            wallet_locked: true,
            ..policy::Facts::default()
        };
        for tx in &txs {
            let v = policy::evaluate_with(tx, false, locked)
                .map_err(|e| stop("policy_denied", format!("{e:#}")))?;
            super::decisions::record(c, tx, &v, false);
        }
        return Err(locked_stop(&payer));
    }
    // What live mandates can still collect counts toward the week like a payment (D85).
    for tx in txs.iter_mut().filter(|t| t.asset.is_eth()) {
        let reserved = history.reserved(ctx.net.chain_id, tx.payee_address, store::now())?;
        tx.week_total_wei = tx.week_total_wei.saturating_add(reserved);
    }
    let mandates = history.reserved_by_payer(ctx.net.chain_id, payer.address, store::now())?;
    add_wallet_week(&mut txs, mandates);
    let mut picks = tags::defaults(&history, &txs, &req.tags)?;

    let pres: Vec<Preflight> = txs
        .iter()
        .map(|t| {
            cast::preflight(t, &ctx.net).map_err(|e| stop("preflight_failed", format!("{e:#}")))
        })
        .collect::<Result<_, _>>()?;
    // After preflight, so the password popup can show the fee and a payment that can't go
    // never asks for it; before batching, so nothing is deployed without the password (D117).
    let summary = card(&ctx.net, &payer, &txs, &pres, &picks);
    // A retiring payee is paid by name only with the policy password (D140).
    if !retiring.is_empty() {
        policy_password_with(
            c,
            re,
            &mut store,
            RETIRING_REASON,
            retiring,
            Some(Box::new(summary.clone())),
        )?;
    }
    // An agent's payment to an address that isn't a saved payee has no cap to stop it (D201).
    let unsaved: Vec<String> = txs
        .iter()
        .filter(|t| !t.payee_known)
        .map(|t| format!("{} (not a saved payee)", t.payee_address))
        .collect();
    if !unsaved.is_empty() {
        super::agent_password(
            c,
            re,
            &mut store,
            "pay an address that isn't a saved payee",
            unsaved,
            Some(Box::new(summary.clone())),
        )?;
    }
    override_caps(c, re, &mut store, &mut txs, Some(summary))?;
    // Several payees go in the batching mode the user picks now (D81, D123); a first batch
    // deploys the payer's BatchPayer on its own card before the payments' card.
    let mut plan = None;
    // Batching moves ETH only: a request with a token payment goes out one transaction per
    // payment, as mode A would (D187; see I55 in reference/policy-engine/ISSUES.md).
    let tokens = txs.iter().any(|t| t.token.is_some());
    // A Ledger signs one plain transaction per payment, each read on its screen (D227).
    if txs.len() > 1 && !tokens && payer.ledger.is_none() {
        let estimates = batch::estimates(ctx, &payer, &txs, &pres);
        let mode = batch::ask_mode(c, ctx, re, &mut store, estimates)?;
        let mut p = batch::plan(ctx, &payer, &txs, mode)?;
        if !p.chunk.is_empty() && p.target.is_none() {
            p.target = Some(batch::deploy(c, ctx, re, &payer)?);
        }
        plan = Some(p);
    }
    let outs = match &plan {
        Some(p) => batch::outs(ctx, p, run, &payer, &txs, &pres)?,
        None => (0..txs.len())
            .map(|i| match txs[i].token {
                // An ERC-20 `transfer` to the token's contract, no ETH (D187).
                Some(token) => batch::Out {
                    items: vec![i],
                    to: token,
                    data: cast::transfer_data(txs[i].payee_address, txs[i].amount_wei),
                    value: U256::ZERO,
                    gas: pres[i].gas_units,
                },
                None => batch::Out {
                    items: vec![i],
                    to: txs[i].payee_address,
                    data: Vec::new(),
                    value: txs[i].amount_wei,
                    gas: pres[i].gas_units,
                },
            })
            .collect(),
    };
    let fee = pres[0].gas_price_wei;
    let max_fee = outs.iter().fold(U256::ZERO, |a, o| {
        a.saturating_add(U256::from(o.gas).saturating_mul(fee))
    });
    // ETH covers the ETH payments and every transaction's gas; each token covers its own
    // payments (D187).
    let total = txs
        .iter()
        .filter(|t| t.asset.is_eth())
        .fold(U256::ZERO, |a, t| a.saturating_add(t.amount_wei));
    for (asset, need, held) in token_totals(&txs, &pres) {
        if held < need {
            return Err(stop(
                "preflight_failed",
                format!(
                    "\"{}\" has {}; these payments need {}",
                    payer.name,
                    asset.show(held),
                    asset.show(need)
                ),
            ));
        }
    }
    let balance = pres.iter().map(|p| p.balance_wei).min().unwrap_or_default();
    if balance < total.saturating_add(max_fee) {
        return Err(stop(
            "preflight_failed",
            format!(
                "\"{}\" has {} ETH; these payments and their gas can need {} ETH",
                payer.name,
                fmt_eth(balance),
                fmt_eth(total.saturating_add(max_fee))
            ),
        ));
    }
    let (unsigned, nonces) = build_unsigned(&outs, fee, &ctx.net, &payer)?;
    // What these exact transactions would do, on the node they go to, before the card (D223).
    let calls: Vec<simulate::Call> = outs
        .iter()
        .map(|o| simulate::Call {
            from: payer.address,
            to: o.to,
            data: o.data.clone(),
            value: o.value,
            gas: o.gas,
        })
        .collect();
    let names = namer(&payer, &txs);
    let simulated = simulated(c, ctx, &txs, &calls, &names)?;
    let mut card = card(&ctx.net, &payer, &txs, &pres, &picks);
    card.simulation = simulate::lines(&simulated, &ctx.net, &names);
    card.tags = tags::existing(&ctx.db_path)?;
    card.max_fee_eth = fmt_eth(max_fee);
    card.files = files.iter().map(File::line).collect();
    if let Some(p) = &plan {
        card.notes = batch::notes(p, &txs);
    } else if tokens && txs.len() > 1 {
        card.notes.push(format!(
            "Each payment goes out as its own transaction ({} in all): payments in tokens aren't batched yet.",
            txs.len()
        ));
    }
    if tokens {
        card.notes
            .push("Gas is paid in ETH from this wallet, whatever the payment's asset.".into());
    }
    // How each ENS name was resolved, engine-written (D106), before the batching notes.
    card.notes.splice(0..0, ens_lines);
    // Nonces are mined in order: say so when this payment would queue behind pending ones,
    // whether or not the watchdog is on (D142).
    if let Some(line) = queued_behind(&history, ctx.net.chain_id, &payer)? {
        card.notes.insert(0, line);
    }
    card.notes.push(crate::policy::card_line());
    let (signed, edits) = if let Some(path) = &payer.ledger {
        if outs.len() > 1 {
            card.notes.push(format!(
                "Confirm each of the {} transactions on your Ledger.",
                outs.len()
            ));
        }
        approve_ledger(c, re, &payer, path, card, &unsigned, || {
            resimulate(&ctx.net, &calls, &simulated)
        })?
    } else {
        approve_tagged(c, (re, &ctx.store_path), &payer, card, |key| {
            // Again after the password, just before signing: a chain that changed since the
            // card was drawn stops it here (D223).
            resimulate(&ctx.net, &calls, &simulated)?;
            sign_all(key, &unsigned)
        })?
    };
    tags::edit(&mut picks, &edits, &history)?;
    tags::commit(&mut history, &picks, &txs)?;
    // Stored before anything is written or sent, so a failure here sends nothing.
    let dir = ctx
        .db_path
        .parent()
        .unwrap_or(Path::new("."))
        .join("attachments");
    for f in &files {
        f.store(&dir)?;
    }
    publish(
        (c, re),
        ctx,
        (&mut store, &mut history),
        (&payer, run),
        &txs,
        (&outs, &nonces, &signed, fee),
        &picks,
        (&files, &dir),
    )
}

/// Most files one payment can carry. Their total size is bounded by the socket's line.
const MAX_FILES: usize = 8;

/// An attachment the engine accepted: a plain display name and a type from its extension.
struct File<'a> {
    name: String,
    filetype: String,
    sha256: String,
    bytes: &'a [u8],
}

impl File<'_> {
    fn line(&self) -> String {
        format!(
            "{}, {} bytes, sha256 {}",
            self.name,
            self.bytes.len(),
            &self.sha256[..12]
        )
    }

    /// Writes `dir/<sha256>` (0600) once: the same content is stored once however often it
    /// is attached. Written under a temporary name first, so a crash leaves no partial file.
    fn store(&self, dir: &Path) -> anyhow::Result<()> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let path = dir.join(&self.sha256);
        if path.exists() {
            return Ok(());
        }
        let tmp = dir.join(format!("{}.tmp", self.sha256));
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(self.bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

/// The name is shown on the card, so only plain characters; the type comes from the
/// extension, not from the client.
fn check_files(attachments: &[Attachment]) -> Result<Vec<File<'_>>, Stop> {
    if attachments.len() > MAX_FILES {
        return Err(stop(
            "bad_request",
            format!("at most {MAX_FILES} files per payment"),
        ));
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' ');
    attachments
        .iter()
        .map(|a| {
            let name = a.filename.trim();
            if name.is_empty()
                || name.len() > 64
                || name.starts_with('.')
                || !name.chars().all(plain)
            {
                return Err(stop(
                    "bad_request",
                    format!(
                        "file name {:?}: use 1-64 of a-z, 0-9, space, . _ -",
                        a.filename
                    ),
                ));
            }
            if a.content.is_empty() {
                return Err(stop("bad_request", format!("{name} is empty")));
            }
            let filetype = match name.rsplit_once('.') {
                Some((_, ext)) if !ext.is_empty() => ext.to_ascii_lowercase(),
                _ => "bin".into(),
            };
            Ok(File {
                name: name.to_string(),
                filetype,
                sha256: alloy_primitives::hex::encode(Sha256::digest(&a.content)),
                bytes: &a.content,
            })
        })
        .collect()
}

/// One `ResolvedTx` per payment. A name must be saved already (adding one needs the policy
/// password, through a `directory` request); a bare address is a one-off payee with no cap.
/// The resolved payments, the card's lines about them, and the retiring payees' lines.
pub(super) type Resolved = (Vec<ResolvedTx>, Vec<String>, Vec<String>);

/// The password prompt's reason when a retiring payee is paid by name (D140). The wallet
/// draws this prompt as a refusal with a way through.
pub const RETIRING_REASON: &str = "a payee is retiring";

/// An ENS name is a saved payee's (its address kept from when it was saved), or is looked
/// up now on Sepolia only (D106); a looked-up address that belongs to a saved payee pays that
/// payee, caps included. The second list is the card's lines: the ENS names, and a warning
/// for an address that belongs to a retired payee (D140). The third says which payees are
/// retiring, for the policy password.
pub(super) fn resolve_all(
    req: &PayRequest,
    payer: &Payer,
    store: &Store,
    net: &Network,
) -> Result<Resolved, Stop> {
    let mut txs: Vec<ResolvedTx> = Vec::with_capacity(req.payments.len());
    let mut ens_lines = Vec::new();
    let mut retiring = Vec::new();
    for p in &req.payments {
        let (address, saved) = match resolve::lookup(&p.payee, &store.data) {
            resolve::Lookup::Saved(s) => {
                if let crate::types::PayeeRef::Ens(n) = &p.payee {
                    ens_lines.push(format!(
                        "{n} is the saved payee \"{}\" at {}, the address it was saved with; it isn't looked up again.",
                        s.name, s.address
                    ));
                }
                (s.address, Some(s))
            }
            resolve::Lookup::UnknownName(name) => {
                return Err(stop(
                    "unknown_payee",
                    match store.data.retired_by_name(&name) {
                        Some(r) => format!(
                            "\"{name}\" was retired on {}; pay {} by address if you mean it",
                            day(r.retired_at),
                            r.address
                        ),
                        None => format!("\"{name}\" is not a saved payee; add it first"),
                    },
                ));
            }
            resolve::Lookup::UnknownAddress(a) => (a, None),
            resolve::Lookup::UnknownEns(name) => {
                let r = super::resolve_ens(net, &name, "unknown_payee")?;
                ens_lines.push(r.line());
                let saved = store.data.payee_by_address(r.address).cloned();
                if let Some(s) = &saved {
                    ens_lines.push(format!(
                        "{} is the saved payee \"{}\": its caps apply.",
                        r.address, s.name
                    ));
                }
                (r.address, saved)
            }
        };
        if txs.iter().any(|t| t.payee_address == address) {
            return Err(stop(
                "duplicate_payee",
                format!("{address} appears twice in this request"),
            ));
        }
        // A token is paid only where the engine pins its contract (D187).
        let token = match p.asset {
            Asset::Eth => None,
            Asset::Token(t) => Some(cast::token_address(net, t).ok_or_else(|| {
                stop(
                    "unsupported",
                    format!(
                        "{} isn't paid on {}; only Sepolia and anvil",
                        t.symbol, net.name
                    ),
                )
            })?),
        };
        // A payee capped in ETH but saved before a token was added has no caps in it: paying
        // it that token would be uncapped, so it waits until the caps are set (D187, D188).
        if let Some(sym) = saved.as_ref().and_then(|s| s.missing_token_cap(p.asset)) {
            let name = saved.as_ref().map_or("", |s| s.name.as_str());
            let lower = sym.to_ascii_lowercase();
            return Err(stop(
                "missing_cap",
                format!(
                    "\"{name}\" has ETH caps but no {sym} caps yet; set them first (`payee_set_cap` with {lower}_tx_cap / {lower}_weekly_cap)"
                ),
            ));
        }
        if let Some(s) = &saved
            && s.retiring.is_some()
        {
            retiring.push(format!(
                "\"{}\" is retiring: a mandate still pays it, and new payments by name are refused",
                s.name
            ));
        }
        if saved.is_none()
            && let Some(r) = store.data.retired_by_address(address)
        {
            ens_lines.push(format!(
                "⚠ {address} was \"{}\"'s address, retired on {}. Check this is the payment you meant.",
                r.name,
                day(r.retired_at)
            ));
            if let Some(now) = store.data.payee_by_name(&r.name) {
                ens_lines.push(format!(
                    "\"{}\"'s current address is {}.",
                    now.name, now.address
                ));
            }
        }
        txs.push(resolve::build(
            payer,
            address,
            saved.as_ref(),
            (p.amount_wei, p.asset, token),
            &store.data,
            net.chain_id,
            store::now(),
        ));
    }
    Ok((txs, ens_lines, retiring))
}

/// A unix time as its UTC day, `2026-11-16`.
pub(super) fn day(t: u64) -> String {
    crate::batch::mandate::fmt_day((t / 86_400) as i64)
}

/// The rest of each payment's wallet week (D205): the request's earlier payments in the same
/// asset, so ten small payments can't each pass a limit the ten together are over, and for ETH
/// what the wallet's live mandates can still collect this week.
pub(super) fn add_wallet_week(txs: &mut [ResolvedTx], mandates_eth: U256) {
    for i in 0..txs.len() {
        let sym = txs[i].asset.symbol();
        let earlier = txs[..i]
            .iter()
            .filter(|t| t.asset.symbol() == sym)
            .fold(U256::ZERO, |sum, t| sum.saturating_add(t.amount_wei));
        let mandates = if txs[i].asset.is_eth() {
            mandates_eth
        } else {
            U256::ZERO
        };
        let p = &mut txs[i].policy;
        p.wallet_week_total_wei = p
            .wallet_week_total_wei
            .saturating_add(earlier)
            .saturating_add(mandates);
    }
}

/// Cedar per payment (D204). A payment a rule stops needs the policy password (never created
/// here), unless the rule is one no password overrides (an unknown asset, an unsaved payee the
/// user blocks). `summary`: the payments' card, shown with the password prompt, those the
/// password is for marked. Every decision is recorded with the policy's hash.
pub(super) fn override_caps(
    c: &mut Conn,
    re: &str,
    store: &mut Store,
    txs: &mut [ResolvedTx],
    summary: Option<Card>,
) -> Result<(), Stop> {
    let mut over = Vec::new();
    let mut details = Vec::new();
    for (i, tx) in txs.iter().enumerate() {
        // A Cedar evaluation error is a denial.
        let v = policy::evaluate(tx, false).map_err(|e| stop("policy_denied", format!("{e:#}")))?;
        super::decisions::record(c, tx, &v, false);
        if v.allowed {
            continue;
        }
        if let Some(rule) = v.final_denial() {
            return Err(stop("policy_denied", rule_line(tx, rule)));
        }
        details.extend(v.rules.iter().map(|r| rule_line(tx, r)));
        over.push((i, v.rules));
    }
    if over.is_empty() {
        return Ok(());
    }
    let summary = summary.map(|mut s| {
        for (i, _) in &over {
            if let Some(p) = s.payments.get_mut(*i) {
                p.over_cap = true;
            }
        }
        Box::new(s)
    });
    // The reason before D204 when only caps are in the way, so clients that know it still do.
    let caps_only = over.iter().all(|(_, rules)| {
        rules
            .iter()
            .all(|r| r.starts_with("payee-") && r.contains("-cap-"))
    });
    let reason = if caps_only {
        "a payment is over its cap"
    } else {
        "a payment needs the policy password"
    };
    policy_password_with(c, re, store, reason, details, summary)?;
    for (i, rules) in over {
        let v =
            policy::evaluate(&txs[i], true).map_err(|e| stop("policy_denied", format!("{e:#}")))?;
        // Recorded with the rules the password got it past, not the permit that then allowed it.
        let past = policy::Verdict {
            allowed: v.allowed,
            rules: if v.allowed {
                rules.clone()
            } else {
                v.rules.clone()
            },
        };
        super::decisions::record(c, &txs[i], &past, true);
        if !v.allowed {
            return Err(stop(
                "policy_denied",
                format!(
                    "the payment to {} is denied even with the password",
                    txs[i].payee_address
                ),
            ));
        }
        txs[i].cap_breaches = caps::breaches(&txs[i]);
        txs[i].overrides = rules;
    }
    Ok(())
}

/// One line saying why a rule stopped this payment (D204), from the payment's own numbers.
pub(super) fn rule_line(tx: &ResolvedTx, rule: &str) -> String {
    let who = tx
        .payee_name
        .clone()
        .unwrap_or_else(|| tx.payee_address.to_string());
    let show = |v: Option<U256>| v.map_or_else(|| "none".to_string(), |v| tx.asset.show(v));
    let p = &tx.policy;
    match rule {
        r if r.starts_with("payee-tx-cap-") => format!(
            "{who}: {} against a per-payment cap of {}",
            tx.asset.show(tx.amount_wei),
            show(tx.tx_cap_wei)
        ),
        r if r.starts_with("payee-weekly-cap-") => format!(
            "{who}: {} against a weekly cap of {}",
            tx.asset.show(tx.week_total_wei),
            show(tx.weekly_cap_wei)
        ),
        r if r.starts_with("wallet-tx-cap-") => format!(
            "wallet {}: {} against its per-payment limit of {}",
            tx.payer_name,
            tx.asset.show(tx.amount_wei),
            show(p.wallet_tx_cap_wei)
        ),
        r if r.starts_with("wallet-weekly-cap-") => format!(
            "wallet {}: {} this week against its weekly limit of {}",
            tx.payer_name,
            tx.asset.show(p.wallet_week_total_wei.max(tx.amount_wei)),
            show(p.wallet_weekly_cap_wei)
        ),
        "unsaved-needs-password" => format!(
            "{}: not a saved payee, and your rule for unsaved payees asks for the policy password",
            tx.payee_address
        ),
        "unsaved-blocked" => format!(
            "{} is not a saved payee, and your rule pays saved payees only; save it first, or change the rule",
            tx.payee_address
        ),
        "payee-cooling-off" => format!(
            "{who}: saved {} ago, inside your {} cool-off for new payees",
            span(p.now.saturating_sub(p.payee_added_at.unwrap_or(p.now))),
            span(p.cooloff_secs)
        ),
        "unknown-asset" => format!("{} is not an asset this wallet pays in", tx.asset.symbol()),
        other => format!("{who}: the policy rule {other}"),
    }
}

/// A duration as the user reads it: "40 min", "3 h", "2 days".
fn span(secs: u64) -> String {
    match secs {
        s if s < 3_600 => format!("{} min", s.div_ceil(60).max(1)),
        s if s < 2 * 86_400 => format!("{} h", s / 3_600),
        s => format!("{} days", s / 86_400),
    }
}

/// One unsigned transaction per `Out`, with consecutive nonces (returned beside them).
fn build_unsigned(
    outs: &[batch::Out],
    fee: U256,
    net: &Network,
    payer: &Payer,
) -> Result<(Vec<String>, Vec<u64>), Stop> {
    let first = cast::nonce(net, payer.address)?;
    let tip = cast::priority_fee(net, fee)?;
    let mut raws = Vec::with_capacity(outs.len());
    let mut nonces = Vec::with_capacity(outs.len());
    for (i, o) in outs.iter().enumerate() {
        let nonce = first
            .checked_add(i as u64)
            .ok_or_else(|| anyhow!("nonce overflow"))?;
        raws.push(cast::mktx_call(
            net,
            payer.address,
            Some(o.to),
            &o.data,
            o.value,
            o.gas,
            fee,
            tip,
            nonce,
        )?);
        nonces.push(nonce);
    }
    Ok((raws, nonces))
}

/// Simulates `calls` and applies the policy to what they would do (D223): a failing call or
/// one that moves anything the request didn't ask for stops here, before the card.
fn simulated(
    c: &mut Conn,
    ctx: &Ctx,
    txs: &[ResolvedTx],
    calls: &[simulate::Call],
    names: &dyn Fn(alloy_primitives::Address) -> String,
) -> Result<simulate::Outcome, Stop> {
    let outcome = simulate::run(&ctx.net, calls).map_err(|e| {
        stop(
            "simulation_failed",
            format!("simulating on the node: {e:#}"),
        )
    })?;
    let (state, problems) = match &outcome {
        simulate::Outcome::Reverted { call, reason } => {
            return Err(stop(
                "simulation_failed",
                format!(
                    "simulated on the node, transaction {} of {} would fail ({reason}); nothing was signed",
                    call + 1,
                    calls.len()
                ),
            ));
        }
        simulate::Outcome::Unavailable => (policy::Simulation::Unavailable, Vec::new()),
        simulate::Outcome::Ran(e) => {
            let d = simulate::differences(&simulate::expected(txs, &ctx.net), e, &ctx.net, names);
            let state = if d.is_empty() {
                policy::Simulation::Matched
            } else {
                policy::Simulation::Mismatch
            };
            (state, d)
        }
    };
    for tx in txs {
        let password = tx.overridden();
        let v = policy::evaluate_simulated(tx, password, state)
            .map_err(|e| stop("policy_denied", format!("{e:#}")))?;
        if !v.allowed {
            super::decisions::record(c, tx, &v, password);
            return Err(stop(
                "policy_denied",
                format!(
                    "simulated on the node, these transactions don't do only what was asked: {}. Nothing was signed",
                    problems.join("; ")
                ),
            ));
        }
    }
    Ok(outcome)
}

/// The same calls once more, after the password and before signing: anything but the
/// effects the card showed stops it (D223). A node that can't simulate is not asked again.
pub(super) fn resimulate(
    net: &Network,
    calls: &[simulate::Call],
    first: &simulate::Outcome,
) -> Result<(), Stop> {
    let simulate::Outcome::Ran(before) = first else {
        return Ok(());
    };
    let changed = |why: String| {
        stop(
            "simulation_changed",
            format!(
                "{why} since the card was shown; nothing was signed. Try again to see the new card"
            ),
        )
    };
    match simulate::run(net, calls) {
        Ok(simulate::Outcome::Ran(now))
            if now.movements == before.movements && now.approvals == before.approvals =>
        {
            Ok(())
        }
        Ok(simulate::Outcome::Ran(_)) => {
            Err(changed("what these transactions would move changed".into()))
        }
        Ok(simulate::Outcome::Reverted { call, reason }) => Err(changed(format!(
            "transaction {} would now fail ({reason})",
            call + 1
        ))),
        Ok(simulate::Outcome::Unavailable) => Err(changed("the node stopped simulating".into())),
        Err(e) => Err(stop(
            "simulation_failed",
            format!("simulating again before signing: {e:#}; nothing was signed"),
        )),
    }
}

/// How the simulation's lines name an address: the payer and payees as the card does.
fn namer(payer: &Payer, txs: &[ResolvedTx]) -> impl Fn(alloy_primitives::Address) -> String {
    let mut known: Vec<(alloy_primitives::Address, String)> =
        vec![(payer.address, format!("{} (this wallet)", payer.name))];
    for t in txs {
        let label = match &t.payee_name {
            Some(n) => format!("{n} ({:#x})", t.payee_address),
            None => format!("{:#x}", t.payee_address),
        };
        known.push((t.payee_address, label));
    }
    move |a| {
        known
            .iter()
            .find(|(k, _)| *k == a)
            .map_or_else(|| format!("{a:#x}"), |(_, n)| n.clone())
    }
}

/// The approval card, from resolved data only.
fn card(
    net: &Network,
    payer: &Payer,
    txs: &[ResolvedTx],
    pres: &[Preflight],
    picks: &[tags::Pick],
) -> Card {
    let sum =
        |f: &dyn Fn(usize) -> U256| (0..txs.len()).fold(U256::ZERO, |a, i| a.saturating_add(f(i)));
    Card {
        network: net.name.into(),
        chain_id: net.chain_id,
        payer_name: payer.name.clone(),
        payer_address: payer.address.to_string(),
        balance_eth: fmt_eth(pres.iter().map(|p| p.balance_wei).min().unwrap_or_default()),
        payments: txs
            .iter()
            .zip(picks)
            .map(|(t, p)| CardPayment {
                payee_name: t.payee_name.clone(),
                payee_address: t.payee_address.to_string(),
                saved: t.payee_known,
                // In the payment's own asset (D187).
                asset: t.asset.symbol().into(),
                amount_eth: t.asset.plain(t.amount_wei),
                tx_cap_eth: t.tx_cap_wei.map(|w| t.asset.plain(w)),
                weekly_cap_eth: t.weekly_cap_wei.map(|w| t.asset.plain(w)),
                week_total_eth: t.asset.plain(t.week_total_wei),
                over_cap: t.overridden(),
                tag: p.tag.clone(),
                tag_source: p.source.into(),
                suggested_tag: p.suggested.clone(),
                tag_is_new: p.is_new,
            })
            .collect(),
        total_eth: fmt_eth(sum(&|i| {
            if txs[i].asset.is_eth() {
                txs[i].amount_wei
            } else {
                U256::ZERO
            }
        })),
        tokens: token_totals(txs, pres)
            .into_iter()
            .map(|(a, total, balance)| CardToken {
                asset: a.symbol().into(),
                total: a.plain(total),
                balance: a.plain(balance),
            })
            .collect(),
        max_fee_eth: fmt_eth(sum(&|i| {
            U256::from(pres[i].gas_units).saturating_mul(pres[i].gas_price_wei)
        })),
        tags: Vec::new(),
        files: Vec::new(),
        notes: Vec::new(),
        simulation: Vec::new(),
        signer: None,
        speed: None,
    }
}

/// Per token in the request (D187): what its payments add up to and the smallest balance
/// the preflights read, in request order of first appearance.
fn token_totals(txs: &[ResolvedTx], pres: &[Preflight]) -> Vec<(Asset, U256, U256)> {
    let mut out: Vec<(Asset, U256, U256)> = Vec::new();
    for (t, p) in txs.iter().zip(pres) {
        if t.asset.is_eth() {
            continue;
        }
        let held = p.token_balance.unwrap_or_default();
        match out.iter_mut().find(|(a, _, _)| *a == t.asset) {
            Some((_, total, balance)) => {
                *total = total.saturating_add(t.amount_wei);
                *balance = (*balance).min(held);
            }
            None => out.push((t.asset, t.amount_wei, held)),
        }
    }
    out
}

/// Shows the card until the right keystore password signs every transaction, or the user
/// declines. The key exists only inside this function. Wrong guesses count towards the
/// backoff kept next to `store` (`tries`).
pub fn approve_and_sign(
    c: &mut Conn,
    (re, store): (&str, &Path),
    payer: &Payer,
    card: Card,
    unsigned: &[String],
) -> Result<Vec<String>, Stop> {
    approve_with_key(c, (re, store), payer, card, |key| sign_all(key, unsigned))
}

fn sign_all(key: &k256::ecdsa::SigningKey, unsigned: &[String]) -> Result<Vec<String>, Stop> {
    unsigned
        .iter()
        .map(|u| sign::sign(key, u).map_err(|e| stop("signing_failed", format!("{e:#}"))))
        .collect()
}

/// `approve_and_sign` for transactions that need the key to be built (an EIP-7702
/// authorization): `then` runs once, with the payer's key, after the card is approved.
pub fn approve_with_key<T>(
    c: &mut Conn,
    (re, store): (&str, &Path),
    payer: &Payer,
    card: Card,
    then: impl FnOnce(&k256::ecdsa::SigningKey) -> Result<T, Stop>,
) -> Result<T, Stop> {
    approve_tagged(c, (re, store), payer, card, then).map(|(t, _)| t)
}

/// `approve_with_key`, also returning the tag changes the user made on the card (D91).
pub fn approve_tagged<T>(
    c: &mut Conn,
    (re, store): (&str, &Path),
    payer: &Payer,
    card: Card,
    then: impl FnOnce(&k256::ecdsa::SigningKey) -> Result<T, Stop>,
) -> Result<(T, Vec<TagEdit>), Stop> {
    approve_choices(c, (re, store), payer, card, then).map(|(t, tags, _)| (t, tags))
}

/// `approve_tagged`, also returning the speed the user picked on a card that offers one
/// (D139): one of `engine_proto::SPEEDS`, or the card's own when the answer names none.
pub fn approve_choices<T>(
    c: &mut Conn,
    (re, store): (&str, &Path),
    payer: &Payer,
    card: Card,
    then: impl FnOnce(&k256::ecdsa::SigningKey) -> Result<T, Stop>,
) -> Result<(T, Vec<TagEdit>, Option<String>), Stop> {
    let offered = card.speed.clone();
    // Nothing is signed for a locked wallet, whatever the flow (D226). `move_out` is the one
    // way out, and passes the wallet as unlocked on purpose.
    if payer.locked {
        return Err(locked_stop(payer));
    }
    if payer.ledger.is_some() {
        return Err(stop(
            "unsupported",
            format!(
                "\"{}\" is a Ledger wallet: it pays and can be locked; recurring setups, deposits, speed-ups and moving out need a keystore wallet for now",
                payer.name
            ),
        ));
    }
    let path = keystore_dir()?.join(&payer.account);
    // Before the card asks for a password: a key file others could read is never used (D225).
    sign::check_private(&path).map_err(|e| stop("key_file_unsafe", format!("{e:#}")))?;
    tries::check(store, "keystore")?;
    for wrong_tries in 0..KEYSTORE_TRIES {
        let prompt = Prompt::Approve {
            card: card.clone(),
            wrong_tries,
        };
        let (password, edits, speed) = match c.ask(re, prompt)? {
            Answer::Secret { secret } => (Zeroizing::new(secret), Vec::new(), None),
            Answer::Approve {
                secret,
                tags,
                speed,
            } => (Zeroizing::new(secret), tags, speed),
            _ => return Err(stop("declined", "the user declined the payment")),
        };
        let Some(key) = sign::unlock_file(&path, &password)? else {
            eprintln!("request {re}: wrong keystore password");
            tries::wrong(store, "keystore")?;
            continue;
        };
        tries::right(store, "keystore")?;
        if sign::address_of(&key) != payer.address {
            return Err(stop(
                "keystore_mismatch",
                format!(
                    "the keystore for \"{}\" holds a different address",
                    payer.name
                ),
            ));
        }
        strengthen_once(&path, &key, &password);
        // A speed only counts on a card that offered one, and only a known one.
        let speed = match (&offered, speed) {
            (Some(_), Some(s)) if engine_proto::SPEEDS.contains(&s.as_str()) => Some(s),
            (Some(o), _) => Some(o.clone()),
            (None, _) => None,
        };
        return then(&key).map(|t| (t, edits, speed));
    }
    Err(stop(
        "wrong_password",
        "three wrong keystore passwords; nothing was sent",
    ))
}

/// The card for a Ledger wallet (D227): approved in the client with no password, then each
/// transaction is read and confirmed on the device, which signs it. `before` runs between the
/// approval and the device (the second simulation).
fn approve_ledger(
    c: &mut Conn,
    re: &str,
    payer: &Payer,
    path: &str,
    mut card: Card,
    unsigned: &[String],
    before: impl FnOnce() -> Result<(), Stop>,
) -> Result<(Vec<String>, Vec<TagEdit>), Stop> {
    card.signer = Some("ledger".into());
    card.notes.push(
        "Signed on your Ledger: check the recipient and amount on its screen before you confirm."
            .into(),
    );
    let edits = match c.ask(
        re,
        Prompt::Approve {
            card,
            wrong_tries: 0,
        },
    )? {
        Answer::Approve { tags, .. } => tags,
        Answer::Secret { .. } | Answer::Yes => Vec::new(),
        _ => return Err(stop("declined", "the user declined the payment")),
    };
    before()?;
    let mut device = super::ledger::open().map_err(super::ledger::ledger_stop)?;
    let signed = unsigned
        .iter()
        .map(|u| {
            super::ledger::sign_tx(device.as_mut(), path, u, payer.address)
                .map_err(super::ledger::ledger_stop)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((signed, edits))
}

/// The answer for anything a locked wallet would sign (D226).
pub(super) fn locked_stop(payer: &Payer) -> Stop {
    stop(
        "wallet_locked",
        format!(
            "\"{}\" is locked: nothing is signed for it. Unlock it with the policy password, or move everything out of it to another of your wallets",
            payer.name
        ),
    )
}

/// A wallet keystore below the standard scrypt cost is re-encrypted at it the first time its
/// password opens it (D225): same key, same password, same address. A failure is logged and
/// changes nothing; the old file still works.
fn strengthen_once(path: &Path, key: &k256::ecdsa::SigningKey, password: &str) {
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    if !sign::is_weak(&bytes) {
        return;
    }
    match sign::strengthen(key, password).and_then(|json| sign::replace_private(path, &json)) {
        Ok(()) => eprintln!(
            "re-encrypted {} at scrypt n = 2^{}",
            path.display(),
            sign::STRONG_LOG_N
        ),
        Err(e) => eprintln!("keeping {} as it is: {e:#}", path.display()),
    }
}

/// The card line for a payment that would wait behind `payer`'s pending ones on this chain
/// (D142), counting the ones pending over `watch::STUCK_AGE_SECS` as stuck. None when
/// nothing from this wallet is pending.
fn queued_behind(
    history: &storage::Writer,
    chain_id: u64,
    payer: &Payer,
) -> anyhow::Result<Option<String>> {
    let mine = |rows: Vec<storage::PendingTx>| -> std::collections::BTreeSet<String> {
        (rows.into_iter())
            .filter(|p| {
                p.payer_address
                    .eq_ignore_ascii_case(&payer.address.to_string())
            })
            .map(|p| p.tx_hash)
            .collect()
    };
    let pending = mine(history.pending(chain_id, 0)?);
    if pending.is_empty() {
        return Ok(None);
    }
    let stuck = mine(history.pending(chain_id, watch::STUCK_AGE_SECS)?).len();
    Ok(Some(format!(
        "⚠ {} earlier transaction(s) from \"{}\" are still pending{}: this one is mined only after them. `speed up` or `cancel` a stuck one first, or approve to queue this behind it",
        pending.len(),
        payer.name,
        if stuck > 0 {
            format!(
                ", {stuck} of them for over {} minutes",
                watch::STUCK_AGE_SECS / 60
            )
        } else {
            String::new()
        }
    )))
}

/// The engine user's Foundry keystores: `$HOME/.foundry/keystores`.
pub fn keystore_dir() -> anyhow::Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("HOME").ok_or_else(|| anyhow!("HOME is not set"))?)
            .join(".foundry")
            .join("keystores"),
    )
}

/// Records every payment pending (with its nonce) before anything is broadcast, then
/// publishes each transaction in nonce order, records its hash in both ledgers, waits for
/// its receipt and settles its payments. The first transaction that fails to publish stops
/// the rest: their nonces would sit behind a gap that never fills, so they are not sent.
#[allow(clippy::too_many_arguments)]
fn publish(
    (c, re): (&mut Conn, &str),
    ctx: &Ctx,
    (store, history): (&mut Store, &mut storage::Writer),
    (payer, run): (&Payer, &str),
    txs: &[ResolvedTx],
    (outs, nonces, raws, fee): (&[batch::Out], &[u64], &[String], U256),
    picks: &[tags::Pick],
    (files, dir): (&[File<'_>], &Path),
) -> Outcome {
    let net = &ctx.net;
    history.import_legacy(&store.data.ledger)?;
    let mut rows = Vec::with_capacity(txs.len());
    for (tx, pick) in txs.iter().zip(picks) {
        let source = match (&tx.payee_name, tx.payee_known) {
            (Some(_), true) => Some("saved_payee"),
            (Some(_), false) => Some("user_typed"),
            (None, _) => None,
        };
        rows.push(
            history.reserve(&storage::NewTx {
                run_id: run,
                input_filename: None,
                input_filetype: Some("json"),
                chain_id: net.chain_id,
                network_name: net.name,
                payer_wallet_name: &payer.name,
                payer_address: payer.address,
                payee_address: tx.payee_address,
                payee_name: tx.payee_name.as_deref(),
                payee_name_source: source,
                counterparty_type: None,
                memo: None,
                amount_wei: tx.amount_wei,
                // NULL for a token: no ETH sum may count it (D187).
                amount_gwei: tx
                    .asset
                    .is_eth()
                    .then(|| caps::amount_gwei(tx.amount_wei).ok())
                    .flatten(),
                occurred_at: store::now(),
                overridden: tx.overridden(),
                breaches: &tx.cap_breaches,
                tx_cap_wei: tx.tx_cap_wei,
                weekly_cap_wei: tx.weekly_cap_wei,
                week_total_before_wei: tx.week_total_wei.saturating_sub(tx.amount_wei),
                policy_version: storage::POLICY_VERSION,
                approver: c.peer.as_deref(),
                tags: std::slice::from_ref(&pick.tag),
                token: tx
                    .token
                    .map(|a| (tx.asset.symbol(), a, tx.asset.decimals())),
            })?,
        );
    }
    for row in &rows {
        for f in files {
            history.add_attachment(
                row,
                &f.name,
                &f.filetype,
                &dir.join(&f.sha256),
                &f.sha256,
                f.bytes.len(),
            )?;
        }
    }
    let mut entries = Vec::with_capacity(txs.len());
    for (tx, row) in txs.iter().zip(&rows) {
        let entry = store.reserve(tx, net.chain_id)?;
        store.link(entry, row)?;
        entries.push(entry);
    }
    for (o, nonce) in outs.iter().zip(nonces) {
        for &i in &o.items {
            history.record_nonce(&rows[i], *nonce)?;
        }
    }

    let mut status = vec![("not_sent", None::<String>); txs.len()];
    let mut stopped = false;
    // What the node said when it refused a broadcast, for the answer (D103).
    let mut refused: Option<String> = None;
    let mut watching = !store.data.watchdog_off;
    let limit = watch::limit(&store.data);
    // Why a payment nobody was asked about isn't mined, for the answer (D142).
    let mut quiet: Vec<String> = Vec::new();
    for (n, (o, raw)) in outs.iter().zip(raws).enumerate() {
        let not_paid = |history: &mut storage::Writer, store: &mut Store| -> anyhow::Result<()> {
            for &i in &o.items {
                history.abandon(&rows[i])?;
                store.settle_not_paid(entries[i])?;
            }
            Ok(())
        };
        if stopped {
            not_paid(history, store)?;
            continue;
        }
        // Write-ahead (D83): the hash is keccak256 of the signed bytes, so it is saved in both
        // ledgers before the broadcast. A crash or an unclear `cast publish` error can then
        // never leave a transaction on chain that the ledgers can't find.
        let hash = match cast::raw_tx_hash(raw) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("the signed transaction can't be hashed ({e:#}); not sent");
                stopped = true;
                not_paid(history, store)?;
                for &i in &o.items {
                    status[i] = ("failed", None);
                }
                continue;
            }
        };
        if let Err(e) = history.add_broadcast(&hash, &hash, "original", raw) {
            eprintln!("{hash}: saving the signed transaction: {e:#}");
        }
        for &i in &o.items {
            record_hash(history, store, &rows[i], entries[i], &hash);
            status[i] = ("unknown", Some(hash.clone()));
        }
        if let Err(e) = super::publish(net, history, raw, Some(run), "payment") {
            stopped = true;
            // `cast publish` can fail before or after the node took the transaction. Only a
            // node that says it doesn't hold it makes the payment not sent; otherwise the
            // outcome is unknown, which never frees the cap.
            if let Ok(false) = cast::knows_tx(net, &hash) {
                eprintln!("refused by the node ({e:#}); this and later payments not sent");
                refused = Some(format!("the node refused {hash}: {e:#}"));
                for &i in &o.items {
                    if let Err(e) = history.forget_hash(&rows[i], &hash) {
                        eprintln!("{hash}: {e:#}");
                    }
                    status[i] = ("failed", None);
                }
                if let Err(e) = history.drop_broadcast(&hash) {
                    eprintln!("{hash}: {e:#}");
                }
                not_paid(history, store)?;
            }
            continue;
        }
        let what: Vec<String> = o
            .items
            .iter()
            .map(|&i| {
                let t = &txs[i];
                let who = t
                    .payee_name
                    .clone()
                    .unwrap_or_else(|| t.payee_address.to_string());
                format!("Paying {who} {} ({hash})", t.asset.show(t.amount_wei))
            })
            .collect();
        let behind = outs.len() - n - 1;
        let waited = watch::wait(
            c,
            ctx,
            re,
            history,
            payer,
            &hash,
            &what,
            behind,
            (&mut watching, limit),
        );
        let receipt = match waited {
            watch::Waited::Mined(r, false) => r,
            watch::Waited::Mined(r, true) => {
                // The cancel landed at this nonce: these payments were not made, and the
                // rest of the request is not sent (the user stopped it).
                stopped = true;
                for &i in &o.items {
                    batch::settle_cancelled(
                        history,
                        store,
                        (&rows[i], Some(entries[i])),
                        &r,
                        o.items.len() as u64,
                        watch::signed_of(history, &r.tx_hash),
                    )?;
                    status[i] = ("cancelled", Some(r.tx_hash.clone()));
                }
                continue;
            }
            // Left pending on purpose: an unknown outcome must never under-count.
            watch::Waited::Unknown(why) => {
                eprintln!("{hash}: outcome unknown");
                quiet.extend(why);
                continue;
            }
        };
        let hash = receipt.tx_hash.clone();
        let payees: Vec<_> = o.items.iter().map(|&i| txs[i].payee_address).collect();
        let mut paid = batch::outcomes(net, &ctx.store_path, &receipt, payer.address, run, &payees);
        // A token payment is paid only on its `Transfer` log (D187); logs that can't be read
        // leave it unknown, never paid.
        if let ([i], true) = (o.items.as_slice(), receipt.success)
            && let Some(token) = txs[*i].token
        {
            let t = &txs[*i];
            let chain = crate::batch::chain::Chain {
                net,
                keys: crate::batch::chain::Keys::User,
            };
            paid = vec![match chain.receipt_with_logs(&receipt.tx_hash) {
                Ok(Some((_, logs))) => Some(cast::transferred(
                    &logs,
                    token,
                    payer.address,
                    t.payee_address,
                    t.amount_wei,
                )),
                Ok(None) => None,
                Err(e) => {
                    eprintln!("{}: reading the transfer's logs: {e:#}", receipt.tx_hash);
                    None
                }
            }];
        }
        for (&i, p) in o.items.iter().zip(paid) {
            let Some(p) = p else { continue };
            batch::settle(
                history,
                store,
                (&rows[i], Some(entries[i])),
                &receipt,
                (p, o.items.len() as u64),
                // The fees of the transaction that was mined: a speed-up's, if it was one.
                watch::signed_of(history, &receipt.tx_hash).or(Some((o.gas, fee))),
            )?;
            status[i] = (
                match (p, receipt.success) {
                    (true, _) => "sent",
                    (false, true) => "failed",
                    (false, false) => "reverted",
                },
                Some(hash.clone()),
            );
        }
        // Best effort: a missing block time leaves the column empty, nothing else.
        if let Ok(t) = cast::block_time(net, receipt.block) {
            history.set_block_time(net.chain_id, receipt.block, t)?;
        }
    }
    let results: Vec<Value> = txs
        .iter()
        .zip(&status)
        .zip(picks)
        .map(|((t, (s, h)), p)| {
            let who = (t.payee_name.clone()).unwrap_or_else(|| t.payee_address.to_string());
            let mut summary = crate::log::summary(
                s,
                &t.asset.show(t.amount_wei),
                &who,
                &payer.name,
                net.name,
                std::slice::from_ref(&p.tag),
                None,
                !t.cap_breaches.is_empty(),
            );
            // What the week's cap leaves, counting this payment and what mandates can collect.
            if let (true, Some(cap)) = (*s == "sent", t.weekly_cap_wei) {
                summary += &format!(
                    " {who} has {} of the {} weekly cap left.",
                    t.asset.show(cap.saturating_sub(t.week_total_wei)),
                    t.asset.show(cap)
                );
            }
            json!({"payee_address": t.payee_address.to_string(), "payee": who, "amount": t.asset.show(t.amount_wei), "status": s, "tx_hash": h, "tag": p.tag, "tag_source": p.source, "summary": summary})
        })
        .collect();
    let sent = status.iter().filter(|(s, _)| *s == "sent").count();
    let data = json!({ "txs": results, "payer": payer.name, "network": net.name });
    if status.iter().any(|(s, _)| *s == "unknown") {
        let mut message = "a payment may have gone out; it stays pending until reconciled                            (`speed up <hash>` or `cancel <hash>` if it is stuck)"
            .to_string();
        if !quiet.is_empty() {
            message += &format!(
                ". The watchdog is off, so you weren't asked: {}. Later payments from \"{}\" wait behind it",
                quiet.join("; "),
                payer.name
            );
        }
        return Err(Stop {
            code: "unknown_outcome",
            message,
            data,
        });
    }
    if sent < txs.len() {
        return Err(Stop {
            code: "not_sent",
            message: match &refused {
                Some(r) => format!("{sent} of {} payments went through; {r}", txs.len()),
                None => format!("{sent} of {} payments went through", txs.len()),
            },
            data,
        });
    }
    Ok((format!("sent {sent} payment(s)"), data))
}

/// Saved before waiting, so a receipt that comes late is settled by reconcile. A failure
/// is logged: the payment is out, and both entries stay pending (counted) either way.
fn record_hash(
    history: &mut storage::Writer,
    store: &mut Store,
    row: &str,
    entry: u64,
    hash: &str,
) {
    if let Err(e) = history
        .record_hash(row, hash)
        .and_then(|_| store.record_hash(entry, hash))
    {
        eprintln!("{hash}: recording the hash failed: {e:#}");
    }
}

#[cfg(test)]
mod tests {

    // regression: D205
    #[test]
    fn a_payments_wallet_week_counts_the_requests_earlier_payments_in_its_asset() {
        let base = crate::policy::tests::tx(1, 1, None, None);
        let mut usdc = base.clone();
        usdc.asset = crate::types::Asset::Token(&crate::types::USDC);
        let mut txs = vec![base.clone(), usdc, base.clone(), base];
        for t in &mut txs {
            t.policy.wallet_week_total_wei = t.amount_wei;
        }
        super::add_wallet_week(&mut txs, U256::from(7u64));
        let gwei = U256::from(1_000_000_000u64);
        let got: Vec<U256> = txs.iter().map(|t| t.policy.wallet_week_total_wei).collect();
        // ETH: itself, the ETH before it, and the mandates; USDC: itself only.
        assert_eq!(
            got,
            vec![
                gwei + U256::from(7u64),
                gwei,
                gwei * U256::from(2u64) + U256::from(7u64),
                gwei * U256::from(3u64) + U256::from(7u64)
            ]
        );
    }
    use super::*;

    #[test]
    fn the_card_adds_up() {
        let mut a = policy::tests::tx(1, 1, None, None);
        let mut b = policy::tests::tx(2, 2, None, None);
        a.payee_address = alloy_primitives::Address::repeat_byte(2);
        b.payee_address = alloy_primitives::Address::repeat_byte(3);
        let pre = Preflight {
            balance_wei: U256::from(10u64).pow(U256::from(18u64)),
            gas_units: 21_000,
            gas_price_wei: U256::from(1_000_000_000u64),
            token_balance: None,
        };
        let payer = Payer {
            name: "savings".into(),
            address: alloy_primitives::Address::repeat_byte(1),
            account: "savings".into(),
            locked: false,
            ledger: None,
        };
        let net = cast::network("anvil").unwrap();
        let pick = tags::Pick {
            tag: "rent".into(),
            source: "suggested",
            suggested: None,
            is_new: false,
            link: false,
        };
        let card = card(
            &net,
            &payer,
            &[a, b],
            &[pre.clone(), pre],
            &[pick.clone(), pick],
        );
        assert_eq!(card.total_eth, fmt_eth(U256::from(3_000_000_000u64)));
        assert_eq!(card.max_fee_eth, "0.000042");
        assert_eq!(card.payments.len(), 2);
        assert_eq!(card.payments[1].tag, "rent");
        assert_eq!(card.balance_eth, "1");
    }
}
