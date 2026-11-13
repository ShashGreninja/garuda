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
use engine_proto::{Answer, Card, Prompt};

use crate::input::fmt_eth;
use crate::multi::send::{Fees, STUCK_BLOCKS, bump, is_stuck};
use crate::store::{Payer, Store};
use crate::types::Receipt;
use crate::{cast, storage};

use super::conn::{Conn, Stop, stop};
use super::pay::{RECEIPT_TRIES, approve_and_sign};
use super::{Ctx, sign};

/// No new block for this long also counts as stuck: a halted chain or an anvil with
/// automine off would otherwise hold the request (and the daemon's lock) forever.
const STUCK_SECS: u64 = 60;

pub enum Waited {
    /// Mined: the receipt, and whether it was the cancel.
    Mined(Receipt, bool),
    /// Not known yet; reconcile settles it later.
    Unknown,
}

fn gwei(w: U256) -> String {
    format!("{} gwei", fmt_eth(w * U256::from(1_000_000_000u64)))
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
    watching: &mut bool,
) -> Waited {
    let net = &ctx.net;
    // Nothing saved to re-sign (saving the broadcast failed): wait as with the watchdog off.
    if !*watching || !matches!(history.broadcasts(first), Ok(Some(_))) {
        return match cast::wait_receipt(net, first, RECEIPT_TRIES) {
            Ok(r) => Waited::Mined(r, false),
            Err(_) => Waited::Unknown,
        };
    }
    let mut from = cast::head(net).map(|h| h.0).unwrap_or(0);
    let mut since = Instant::now();
    // A speed-up or cancel that failed is said on the next prompt.
    let mut failed: Option<String> = None;
    loop {
        let Ok(Some((_, sent))) = history.broadcasts(first) else {
            return Waited::Unknown;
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
            format!(
                "Its max fee {} is under the base fee {}, so it can't be mined",
                gwei(fees.max_fee),
                gwei(base)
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
        let answer = c.ask(re, Prompt::Stuck { lines, choices });
        match answer {
            Ok(Answer::Choice { choice }) if choice == "speed_up" || choice == "cancel" => {
                if let Err(e) = replace(c, ctx, re, history, payer, first, choice == "cancel") {
                    eprintln!("request {re}: {choice}: {}", e.message);
                    failed = Some(format!("The last {choice} was not sent: {}", e.message));
                }
            }
            Ok(Answer::Choice { choice }) if choice == "wait" => {}
            _ => {
                *watching = false;
                return Waited::Unknown;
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

/// `speed up` / `cancel` for a payment that was sent under `hash` (any of its hashes).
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
    let rows = pending_rows(&history, ctx, &first)?;
    let Some(row) = rows.first() else {
        return Err(stop("not_pending", "that payment is no longer pending"));
    };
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
    let new = replace(c, ctx, re, &mut history, &payer, &first, cancel)?;
    Ok((
        format!("sent {new}; reconcile settles the payment by whichever transaction is mined"),
        serde_json::json!({ "tx_hash": new, "first_hash": first }),
    ))
}

/// `tx_control` with target `"stuck"`: every payment the daemon sent that is still pending on
/// this network, walked in nonce order (lowest first, per wallet, since an account's nonces
/// are mined in order), each on the watchdog's own `Stuck` prompt (D83, D97). `wait` leaves
/// it and goes on; `stop` ends the walk. `asked` is what the request asked for, said on
/// each prompt; the user still picks.
pub fn walk_stuck(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    store: &Store,
    asked: &str,
) -> super::conn::Outcome {
    let net = &ctx.net;
    let mut history = storage::Writer::open(&ctx.db_path)?;
    let rows = history.pending(net.chain_id, 0)?;
    // One entry per transaction: (payer, nonce, first hash, its payments).
    let mut txs: Vec<(String, u64, String, Vec<storage::PendingTx>)> = Vec::new();
    for r in rows {
        if let Some(t) = txs.iter_mut().find(|t| t.2 == r.tx_hash) {
            t.3.push(r);
            continue;
        }
        let Some((_, sent)) = history.broadcasts(&r.tx_hash)? else {
            continue;
        };
        let Some(fees) = sent.last().and_then(|(_, _, raw)| sign::priced(raw).ok()) else {
            continue;
        };
        txs.push((
            r.payer_address.to_ascii_lowercase(),
            fees.nonce,
            r.tx_hash.clone(),
            vec![r],
        ));
    }
    if txs.is_empty() {
        return Err(stop(
            "not_pending",
            format!("no payment the daemon sent is pending on {}", net.name),
        ));
    }
    txs.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    let n = txs.len();
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for (k, (payer_addr, nonce, first, payments)) in txs.iter().enumerate() {
        let Some(payer) = store
            .data
            .payers
            .iter()
            .find(|p| p.address.to_string().eq_ignore_ascii_case(payer_addr))
            .cloned()
        else {
            continue;
        };
        // Settled since the list was read (an earlier replacement mined it).
        if pending_rows(&history, ctx, first)?.is_empty() {
            continue;
        }
        let mut lines = vec![format!(
            "Pending payment {} of {n}, from \"{}\" (nonce {nonce})",
            k + 1,
            payer.name
        )];
        for p in payments {
            lines.push(format!(
                "{} ETH to {}",
                fmt_eth(U256::from_str_radix(&p.amount_wei, 10).unwrap_or_default()),
                p.payee_name.as_deref().unwrap_or(&p.payee_address)
            ));
        }
        lines.push(format!("First sent as {first}"));
        if let Ok(m) = cast::mined_nonce(net, payer.address)
            && m < *nonce
        {
            lines.push(format!(
                "It waits for nonce {m}, an earlier transaction of this wallet"
            ));
        }
        lines.push(format!(
            "You asked to {} stuck payments",
            asked.replace('_', " ")
        ));
        let choices = ["wait", "speed_up", "cancel", "stop"]
            .map(String::from)
            .to_vec();
        match c.ask(re, Prompt::Stuck { lines, choices })? {
            Answer::Choice { choice } if choice == "speed_up" || choice == "cancel" => {
                match replace(c, ctx, re, &mut history, &payer, first, choice == "cancel") {
                    Ok(new) => done.push(serde_json::json!({
                        "first_hash": first, "tx_hash": new, "action": choice, "nonce": nonce,
                    })),
                    Err(e) => failed.push(serde_json::json!({
                        "first_hash": first, "action": choice, "error": e.message,
                    })),
                }
            }
            Answer::Choice { choice } if choice == "wait" => {}
            _ => break,
        }
    }
    Ok((
        format!(
            "{} replacement(s) sent, {} failed; reconcile settles each payment by whichever transaction is mined",
            done.len(),
            failed.len()
        ),
        serde_json::json!({ "replaced": done, "failed": failed }),
    ))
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
    payer: &Payer,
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
            match &r.payee_name {
                Some(n) => format!("{n} ({address}) {} ETH", fmt_eth(amount)),
                None => format!("{address} {} ETH", fmt_eth(amount)),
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
        "Max fee {} → {}, tip {} → {}",
        gwei(old.max_fee),
        gwei(new.max_fee),
        gwei(old.tip),
        gwei(new.tip)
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
        total_eth: if cancel { "0".into() } else { fmt_eth(total) },
        max_fee_eth: fmt_eth(U256::from(gas).saturating_mul(new.max_fee)),
        tags: Vec::new(),
        files: Vec::new(),
        notes,
        items: Vec::new(),
        separate_note: None,
    };
    let signed = approve_and_sign(c, (re, &ctx.store_path), payer, card, &[unsigned])?;
    let signed = &signed[0];
    // Saved before the broadcast, like the original (write-ahead), so reconcile can find
    // it whatever `cast publish` says; forgotten only if the node says it doesn't hold it.
    let hash = cast::raw_tx_hash(signed)?;
    let kind = if cancel { "cancel" } else { "speed_up" };
    history.add_broadcast(first, &hash, kind, signed)?;
    if let Err(e) = cast::publish(net, signed) {
        if let Ok(false) = cast::knows_tx(net, &hash) {
            history.drop_broadcast(&hash)?;
            return Err(stop("not_sent", format!("{e:#}")));
        }
        eprintln!("{hash}: the {kind} may have been sent ({e:#}); kept for reconcile");
    }
    Ok(hash)
}
