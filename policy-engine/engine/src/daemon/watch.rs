//! f03_engine_refactor. The watchdog, and speed-up and cancel (D83).
//!
//! An account's nonces are mined in order, so one stuck transaction holds up every later
//! one. A sent transaction counts as stuck after `STUCK_BLOCKS` blocks, when its max fee is
//! under the base fee, or after `STUCK_SECS` with no new block. With the watchdog on, the
//! request that sent it asks what to do: wait, speed up, cancel or stop watching.
//! A speed-up re-signs the same bytes with fees raised by at least 12.5%; a cancel is a
//! 0 ETH send to the payer at the same nonce. Both are shown on a card and signed with the
//! keystore password, and every hash sent is kept (`broadcasts`), so reconcile settles the
//! payment by whichever one is mined.

use std::time::{Duration, Instant};

use alloy_primitives::U256;
use engine_proto::{Answer, Card, CardToken, Prompt};

use crate::input::fmt_eth;
use crate::multi::send::{Fees, STUCK_BLOCKS, bump, is_stuck};
use crate::store::{Payer, Store};
use crate::types::Receipt;
use crate::{cast, storage};

use super::autopay::Speed;
use super::conn::{Conn, Stop, stop};
use super::pay::{RECEIPT_TRIES, approve_and_sign};
use super::{Ctx, sign};

/// No new block for this long also counts as stuck: a halted chain or an anvil with
/// automine off would otherwise hold the request (and the daemon's lock) forever.
const STUCK_SECS: u64 = 60;

/// A pending payment sent this long ago counts as stuck in `pending` and on a new card,
/// without asking the chain (D142): about 15 Sepolia blocks, five times `STUCK_BLOCKS`.
pub const STUCK_AGE_SECS: u64 = 180;

pub enum Waited {
    /// Mined: the receipt, and whether it was the cancel.
    Mined(Receipt, bool),
    /// Not known yet; reconcile settles it later. With the watchdog off nobody was asked,
    /// so this says why it isn't mined, for the answer (D142); `None` when the user chose
    /// `stop` or nothing was saved to look at.
    Unknown(Option<String>),
}

/// The saved `preferences` `speedup_limit` (D142): the most a speed-up or cancel may raise
/// the max fee, as a multiple of the first send's. Normal (4x) until the user picks one.
pub fn limit(data: &crate::store::Data) -> Speed {
    data.speedup_limit
        .as_deref()
        .map_or(Speed::Normal, Speed::parse)
}

/// Why a payment nobody was asked about isn't mined (D142): under the base fee, or just not
/// mined within the wait. `None` when nothing was saved for `first`.
fn quiet_reason(ctx: &Ctx, history: &storage::Writer, first: &str) -> Option<String> {
    let (_, sent) = history.broadcasts(first).ok()??;
    let fees = sign::priced(&sent.last()?.2).ok()?;
    let why = match cast::head(&ctx.net) {
        Ok((_, base)) if base > fees.max_fee => format!(
            "its max fee of {} per gas is under the network's base fee of {}, so it can't be mined until fees fall",
            gwei(fees.max_fee),
            gwei(base)
        ),
        _ => format!(
            "not mined within {} s (nonce {})",
            RECEIPT_TRIES / 4,
            fees.nonce
        ),
    };
    Some(format!("{first} is stuck: {why}"))
}

fn gwei(w: U256) -> String {
    format!("{} gwei", crate::input::fmt_gwei(w))
}

/// Waits for the transaction first sent as `first`, or for one of its replacements. With
/// the watchdog off (or after `stop`) it waits `RECEIPT_TRIES` like before; `watching`
/// turns false once the user stops, for the rest of the request.
#[allow(clippy::too_many_arguments)]
pub fn wait(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    history: &mut storage::Writer,
    payer: &Payer,
    first: &str,
    what: &[String],
    behind: usize,
    watch: (&mut bool, Speed),
) -> Waited {
    let mut span = telemetry::Span::start("engine.wait_receipt");
    let _in = span.enter();
    let waited = wait_inner(c, ctx, re, history, payer, first, what, behind, watch);
    let outcome = match &waited {
        Waited::Mined(_, true) => "cancelled",
        Waited::Mined(r, false) if r.success => "success",
        Waited::Mined(..) => "reverted",
        Waited::Unknown(_) => "pending",
    };
    span.set("tx.outcome", outcome);
    if outcome == "reverted" {
        span.fail();
    }
    telemetry::count("ef_engine_tx_receipts_total", &[("outcome", outcome)]);
    waited
}

#[allow(clippy::too_many_arguments)]
fn wait_inner(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    history: &mut storage::Writer,
    payer: &Payer,
    first: &str,
    what: &[String],
    behind: usize,
    (watching, limit): (&mut bool, Speed),
) -> Waited {
    let net = &ctx.net;
    // Nothing saved to re-sign (saving the broadcast failed): wait as with the watchdog off.
    if !*watching || !matches!(history.broadcasts(first), Ok(Some(_))) {
        return match cast::wait_receipt(net, first, RECEIPT_TRIES) {
            Ok(r) => Waited::Mined(r, false),
            // Off: not asked, but never silent (D142).
            Err(_) => Waited::Unknown(quiet_reason(ctx, history, first)),
        };
    }
    let mut from = cast::head(net).map(|h| h.0).unwrap_or(0);
    let mut since = Instant::now();
    // A speed-up or cancel that failed is said on the next prompt.
    let mut failed: Option<String> = None;
    loop {
        let Ok(Some((_, sent))) = history.broadcasts(first) else {
            return Waited::Unknown(None);
        };
        // Newest first: a replacement is the likelier one to land.
        for (h, kind, _) in sent.iter().rev() {
            if let Ok(r) = cast::wait_receipt(net, h, 1) {
                return Waited::Mined(r, kind == "cancel");
            }
        }
        std::thread::sleep(Duration::from_millis(750));
        let Ok((block, base)) = cast::head(net) else {
            continue;
        };
        let latest = sent.last().and_then(|(_, _, raw)| sign::priced(raw).ok());
        let Some(fees) = latest else { continue };
        let slow = since.elapsed() >= Duration::from_secs(STUCK_SECS);
        if !(is_stuck(from, block, fees.max_fee, base) || slow) {
            continue;
        }
        let mut lines = what.to_vec();
        lines.push(if base > fees.max_fee {
            // Whole fees (gas × price), not prices per unit of gas.
            let gas = U256::from(fees.gas);
            format!(
                "Its gas fee, up to {}, is under the {} the network needs now, so it can't be mined",
                gwei(gas.saturating_mul(fees.max_fee)),
                gwei(gas.saturating_mul(base))
            )
        } else if block >= from + STUCK_BLOCKS {
            format!(
                "Not mined after {} blocks (nonce {})",
                block - from,
                fees.nonce
            )
        } else {
            format!("No new block for {STUCK_SECS} s (nonce {})", fees.nonce)
        });
        if let Ok(m) = cast::mined_nonce(net, payer.address)
            && m < fees.nonce
        {
            lines.push(format!(
                "It waits for nonce {m}, an earlier payment: `pending` lists it, speed that one up"
            ));
        }
        lines.extend(failed.take());
        if behind > 0 {
            lines.push(format!(
                "{behind} more transaction(s) in this request wait behind it"
            ));
        }
        let choices = ["wait", "speed_up", "cancel", "stop"]
            .map(String::from)
            .to_vec();
        telemetry::count("ef_engine_tx_receipts_total", &[("outcome", "stuck")]);
        let answer = c.ask(re, Prompt::Stuck { lines, choices });
        match answer {
            Ok(Answer::Choice { choice, .. }) if choice == "speed_up" || choice == "cancel" => {
                let cancel = choice == "cancel";
                if let Err(e) = replace(c, ctx, re, history, (payer, limit), first, cancel) {
                    eprintln!("request {re}: {choice}: {}", e.message);
                    failed = Some(format!("The last {choice} was not sent: {}", e.message));
                }
            }
            Ok(Answer::Choice { choice, .. }) if choice == "wait" => {}
            _ => {
                *watching = false;
                return Waited::Unknown(None);
            }
        }
        from = cast::head(net).map(|h| h.0).unwrap_or(block);
        since = Instant::now();
    }
}

/// The gas limit and max fee `hash` was signed with, if the daemon sent it.
pub fn signed_of(history: &storage::Writer, hash: &str) -> Option<(u64, U256)> {
    let (_, all) = history.broadcasts(hash).ok()??;
    let (_, _, raw) = all.iter().find(|(h, _, _)| h == hash)?;
    sign::priced(raw).ok().map(|p| (p.gas, p.max_fee))
}

/// `speed up` / `cancel` for a payment that was sent under `hash` (any of its hashes), on
/// whichever network it is pending: `ctx` is the daemon's shared context (D92). Same
/// payments, higher fees, signed on a card: no policy password (D83).
pub fn by_hash(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    store: &Store,
    hash: &str,
    cancel: bool,
) -> super::conn::Outcome {
    let mut history = storage::Writer::open(&ctx.db_path)?;
    let Some((first, _)) = history.broadcasts(hash)? else {
        return Err(stop(
            "not_found",
            format!("the daemon sent no transaction {hash}"),
        ));
    };
    let found = super::net::served(&ctx.net, &store.data, &history)
        .into_iter()
        .map(|net| ctx.on(net))
        .find_map(|ctx| {
            let rows = pending_rows(&history, &ctx, &first).ok()?;
            Some((ctx, rows.into_iter().next()?))
        });
    let Some((ctx, row)) = found else {
        return Err(stop("not_pending", "that payment is no longer pending"));
    };
    let ctx = &ctx;
    let payer = store
        .data
        .payers
        .iter()
        .find(|p| {
            p.address
                .to_string()
                .eq_ignore_ascii_case(&row.payer_address)
        })
        .ok_or_else(|| stop("unknown_payer", "the wallet that sent it is gone"))?
        .clone();
    let limit = limit(&store.data);
    let new = replace(c, ctx, re, &mut history, (&payer, limit), &first, cancel)?;
    Ok((
        format!("sent {new}; reconcile settles the payment by whichever transaction is mined"),
        serde_json::json!({ "tx_hash": new, "first_hash": first }),
    ))
}

/// `tx_control` with `target: "stuck"` (D135): the daemon's pending payments on the active
/// network. None is `not_found`; one goes straight to its card; several are listed on a
/// `mode` prompt (`remember` ignored) for the user to pick one. Returns its first hash, for
/// `by_hash`. `ctx` is the daemon's shared context.
pub fn pick_stuck(c: &mut Conn, ctx: &Ctx, re: &str, store: &Store) -> Result<String, Stop> {
    let active = ctx.request()?;
    let history = storage::Writer::open(&ctx.db_path)?;
    // One entry per transaction: the payments of a batch share its hash (D81).
    let mut stuck: Vec<(String, Vec<storage::PendingTx>)> = Vec::new();
    for p in history.pending(active.net.chain_id, 0)? {
        match stuck.iter_mut().find(|(h, _)| *h == p.tx_hash) {
            Some((_, v)) => v.push(p),
            None if history.broadcasts(&p.tx_hash)?.is_some() => {
                stuck.push((p.tx_hash.clone(), vec![p]))
            }
            None => {}
        }
    }
    match stuck.len() {
        0 => {
            return Err(stop(
                "not_found",
                format!("no payment is pending on {}", active.net.name),
            ));
        }
        1 => return Ok(stuck.remove(0).0),
        _ => {}
    }
    let options = stuck
        .iter()
        .map(|(hash, rows)| {
            let total = (rows.iter())
                .map(|p| U256::from_str_radix(&p.amount_wei, 10).unwrap_or_default())
                .fold(U256::ZERO, |a, b| a.saturating_add(b));
            let to: Vec<&str> = (rows.iter())
                .map(|p| p.payee_name.as_deref().unwrap_or(&p.payee_address))
                .collect();
            let sent = (store.data.ledger.iter())
                .find(|e| e.tx_hash.as_deref() == Some(hash))
                .map(|e| e.timestamp);
            // One transaction pays one asset: a token payment is a single `transfer` (D188).
            let asset = rows.first().and_then(|p| p.token_symbol.as_deref());
            engine_proto::ModeOption {
                code: hash.clone(),
                label: format!(
                    "{} to {}",
                    crate::types::display(total, asset),
                    to.join(", ")
                ),
                example: sent.map_or_else(
                    || format!("pending, tx {hash}"),
                    |t| {
                        format!(
                            "waiting {} min, tx {hash}",
                            crate::store::now().saturating_sub(t) / 60
                        )
                    },
                ),
                estimate: None,
            }
        })
        .collect();
    let prompt = Prompt::Mode {
        title: "Which pending payment?".into(),
        options,
        saved: None,
    };
    match c.ask(re, prompt)? {
        Answer::Choice { choice, .. } if stuck.iter().any(|(h, _)| *h == choice) => Ok(choice),
        Answer::Choice { choice, .. } => Err(stop(
            "bad_request",
            format!("{choice:?} is not one of the choices"),
        )),
        _ => Err(stop("declined", "the user cancelled")),
    }
}

fn pending_rows(
    history: &storage::Writer,
    ctx: &Ctx,
    first: &str,
) -> anyhow::Result<Vec<storage::PendingTx>> {
    Ok(history
        .pending(ctx.net.chain_id, 0)?
        .into_iter()
        .filter(|p| p.tx_hash == first)
        .collect())
}

/// Re-signs the newest transaction sent for `first` at its nonce with bumped fees (a
/// speed-up), or replaces it with a 0 ETH self-send (a cancel), on a card. Returns the new
/// hash, saved in `broadcasts` before anything waits on it.
fn replace(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    history: &mut storage::Writer,
    (payer, limit): (&Payer, Speed),
    first: &str,
    cancel: bool,
) -> Result<String, Stop> {
    let net = &ctx.net;
    let Some((_, sent)) = history.broadcasts(first)? else {
        return Err(stop(
            "not_found",
            format!("the daemon sent no transaction {first}"),
        ));
    };
    if !cancel && sent.iter().any(|(_, k, _)| k == "cancel") {
        return Err(stop(
            "cancelled",
            "that payment is being cancelled; `cancel` again raises the cancel's fees",
        ));
    }
    let (_, _, raw) = sent
        .last()
        .ok_or_else(|| stop("not_found", "nothing was sent"))?;
    let old = sign::priced(raw)?;
    if cast::mined_nonce(net, payer.address)? > old.nonce {
        return Err(stop(
            "already_mined",
            format!("nonce {} is already mined; reconcile settles it", old.nonce),
        ));
    }
    let (_, base) = cast::head(net)?;
    let new = bump(
        Fees {
            max_fee: old.max_fee,
            tip: old.tip,
        },
        base,
        cast::priority_fee(net, U256::MAX)?,
    );
    // The user's ceiling on re-pricing (D142): a multiple of the first send's max fee, so
    // repeated speed-ups (each at least +12.5%) can't compound past what they chose. A
    // cancel is never capped: it costs 21,000 gas, and it is the only way to free the nonce
    // when fees spike past the limit, so later payments don't wait behind it.
    let first_fee = (sent.first())
        .and_then(|(_, _, raw)| sign::priced(raw).ok())
        .map_or(old.max_fee, |p| p.max_fee);
    let ceiling = first_fee.saturating_mul(U256::from(limit.ceiling()));
    if !cancel && new.max_fee > ceiling {
        let next = match limit {
            Speed::Economy => Some("normal"),
            Speed::Normal => Some("express"),
            Speed::Express => None,
        };
        return Err(stop(
            "over_limit",
            format!(
                "a speed-up needs a max fee of {} per gas, over your speed-up limit ({}: {}x the first {}); {}",
                gwei(new.max_fee),
                limit.name(),
                limit.ceiling(),
                gwei(first_fee),
                match next {
                    Some(n) => format!(
                        "wait for fees to fall, cancel it (never capped), or raise the limit (`speedup limit {n}`, policy password)"
                    ),
                    None => "wait for fees to fall, or cancel it (never capped)".into(),
                }
            ),
        ));
    }
    let gas = if cancel { 21_000 } else { old.gas };
    let unsigned = if cancel {
        cast::mktx_call(
            net,
            payer.address,
            Some(payer.address),
            &[],
            U256::ZERO,
            gas,
            new.max_fee,
            new.tip,
            old.nonce,
        )?
    } else {
        sign::repriced(raw, new.tip, new.max_fee)?
    };
    let rows = pending_rows(history, ctx, first)?;
    // One transaction pays one asset: a token payment is a single `transfer` (D188).
    let asset = rows
        .first()
        .and_then(|r| r.token_symbol.as_deref())
        .and_then(crate::types::Asset::parse)
        .filter(|a| !a.is_eth());
    let total = rows.iter().fold(U256::ZERO, |a, r| {
        a.saturating_add(U256::from_str_radix(&r.amount_wei, 10).unwrap_or_default())
    });
    let mut notes: Vec<String> = rows
        .iter()
        .map(|r| {
            let amount = U256::from_str_radix(&r.amount_wei, 10).unwrap_or_default();
            // Checksummed, as on the payment's own card (the history keeps it lowercase).
            let address = r
                .payee_address
                .parse::<alloy_primitives::Address>()
                .map_or(r.payee_address.clone(), |a| a.to_string());
            let amount = crate::types::display(amount, r.token_symbol.as_deref());
            match &r.payee_name {
                Some(n) => format!("{n} ({address}) {amount}"),
                None => format!("{address} {amount}"),
            }
        })
        .collect();
    notes.insert(
        0,
        if cancel {
            format!(
                "Cancel nonce {}: a 0 ETH send to yourself. If it is mined first, these are not paid:",
                old.nonce
            )
        } else {
            format!(
                "Speed up nonce {}: the same payments, higher fees. Nothing else changes:",
                old.nonce
            )
        },
    );
    notes.push(format!(
        "Gas fee up to {} → {}",
        gwei(U256::from(old.gas).saturating_mul(old.max_fee)),
        gwei(U256::from(gas).saturating_mul(new.max_fee))
    ));
    let card = Card {
        network: net.name.into(),
        chain_id: net.chain_id,
        payer_name: payer.name.clone(),
        payer_address: payer.address.to_string(),
        balance_eth: fmt_eth(
            crate::batch::chain::Chain {
                net,
                keys: crate::batch::chain::Keys::User,
            }
            .balance(payer.address)?,
        ),
        payments: Vec::new(),
        // A token payment moves no ETH; its amount is under `tokens` (D187, D188).
        total_eth: if cancel || asset.is_some() {
            "0".into()
        } else {
            fmt_eth(total)
        },
        max_fee_eth: fmt_eth(U256::from(gas).saturating_mul(new.max_fee)),
        tags: Vec::new(),
        files: Vec::new(),
        notes,
        tokens: match asset {
            Some(a @ crate::types::Asset::Token(t)) if !cancel => {
                let balance = crate::cast::token_address(net, t)
                    .and_then(|addr| crate::cast::token_balance(net, addr, payer.address).ok());
                vec![CardToken {
                    asset: a.symbol().into(),
                    total: a.plain(total),
                    balance: balance.map_or_else(|| "unknown".into(), |b| a.plain(b)),
                }]
            }
            _ => Vec::new(),
        },
        simulation: Vec::new(),
        signer: None,
        speed: None,
    };
    let signed = approve_and_sign(c, (re, &ctx.store_path), payer, card, &[unsigned])?;
    let signed = &signed[0];
    // Saved before the broadcast, like the original (write-ahead), so reconcile can find
    // it whatever `cast publish` says; forgotten only if the node says it doesn't hold it.
    let hash = cast::raw_tx_hash(signed)?;
    let kind = if cancel { "cancel" } else { "speed_up" };
    history.add_broadcast(first, &hash, kind, signed)?;
    if let Err(e) = super::publish(net, history, signed, None, kind) {
        if let Ok(false) = cast::knows_tx(net, &hash) {
            history.drop_broadcast(&hash)?;
            return Err(stop("not_sent", format!("{e:#}")));
        }
        eprintln!("{hash}: the {kind} may have been sent ({e:#}); kept for reconcile");
    }
    Ok(hash)
}
