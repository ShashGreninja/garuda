//! f03_engine_refactor. A `pay` request over the socket (D72), in `policy-engine run`'s
//! order with the client standing in for the terminal:
//! resolve → Cedar (over a cap: the policy password) → preflight → unsigned transactions →
//! approval card (the keystore password approves and signs) → write-ahead → `cast publish`
//! → receipts. Adapted from WinSol's `review` flow, which signed in the extension.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use alloy_primitives::U256;
use anyhow::anyhow;
use engine_proto::{Answer, Attachment, Card, CardPayment, Prompt, TagEdit};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::input::fmt_eth;
use crate::store::{self, Payer, Store};
use crate::types::{Network, PayRequest, Preflight, ResolvedTx};
use crate::{caps, cast, policy, resolve, storage, tokens};

use super::conn::{Conn, Outcome, Stop, stop};
use super::{Ctx, batch, eip7702, policy_password, sign, tags, tries, watch};
use crate::multi::settings::Method;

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

    let mut txs = resolve_all(&req, &payer, &store, &ctx.net)?;
    // What live mandates can still collect counts toward the week like a payment (D85).
    let wallet_reserved = history.reserved_wallet(ctx.net.chain_id, payer.address, store::now())?;
    for tx in &mut txs {
        let reserved = history.reserved(ctx.net.chain_id, tx.payee_address, store::now())?;
        tx.week_total_wei = tx.week_total_wei.saturating_add(reserved);
        tx.wallet_week_total_wei = tx.wallet_week_total_wei.saturating_add(wallet_reserved);
    }
    override_caps(c, re, &mut store, &mut txs)?;
    let mut picks = tags::defaults(&history, &txs, &req.tags)?;

    let pres: Vec<Preflight> = txs
        .iter()
        .map(|t| {
            match &t.token {
                None => cast::preflight(t, &ctx.net),
                Some(tok) => token_preflight(t, tok, &ctx.net),
            }
            .map_err(|e| stop("preflight_failed", format!("{e:#}")))
        })
        .collect::<Result<_, _>>()?;
    // Several payees go in the saved batching mode (D81); a first batch deploys the
    // payer's BatchPayer on its own card before the payments' card.
    let mut plan = None;
    if txs.len() > 1 {
        let mut p = batch::plan(ctx, &payer, &txs)?;
        let mut separate = false;
        if !p.chunk.is_empty() {
            if p.method == Method::Delegated {
                // D95 and D94: the wallet's opt-in, and no 7702 mandates to orphan.
                eip7702::ensure(c, re, &store, &payer.name, "batching payments")?;
                eip7702::batching_allowed(ctx, &payer)?;
            }
            if p.target.is_none() {
                // The one-time setup card; it can switch to separate payments (D96).
                let target = match p.method {
                    Method::Delegated => eip7702::delegate(c, ctx, re, &store, &payer)?,
                    Method::Contract => batch::deploy(c, ctx, re, &payer)?,
                };
                separate = target.is_none();
                p.target = target;
            }
        }
        if !separate {
            plan = Some(p);
        }
    }
    let one_each: Vec<batch::Out> = (0..txs.len())
        .map(|i| single_out(i, &txs[i], &pres[i]))
        .collect();
    let batched = match &plan {
        Some(p) if !p.chunk.is_empty() => Some(batch::outs(ctx, p, run, &payer, &txs, &pres)?),
        _ => None,
    };
    let fee = pres[0].gas_price_wei;
    let gas_of = |outs: &[batch::Out]| {
        outs.iter().fold(U256::ZERO, |a, o| {
            a.saturating_add(U256::from(o.gas).saturating_mul(fee))
        })
    };
    // The ETH that leaves the wallet: a token payment's `amount_wei` is only its value.
    let total = (txs.iter().filter(|t| t.token.is_none()))
        .fold(U256::ZERO, |a, t| a.saturating_add(t.amount_wei));
    let balance = pres.iter().map(|p| p.balance_wei).min().unwrap_or_default();
    let max_fee = gas_of(batched.as_deref().unwrap_or(&one_each));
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
    let main = build_unsigned(
        batched.as_deref().unwrap_or(&one_each),
        fee,
        &ctx.net,
        &payer,
    )?;
    // D96: a batched card offers one transaction per payment instead, when it is affordable.
    let alt_fee = gas_of(&one_each);
    let alt = match &batched {
        Some(_) if balance >= total.saturating_add(alt_fee) => {
            Some(build_unsigned(&one_each, fee, &ctx.net, &payer)?)
        }
        _ => None,
    };
    let mut card = card(&ctx.net, &payer, &txs, &pres, &picks);
    card.tags = tags::existing(&ctx.db_path)?;
    card.max_fee_eth = fmt_eth(max_fee);
    card.files = files.iter().map(File::line).collect();
    if let Some(p) = &plan {
        card.notes = batch::notes(p, &txs);
    }
    card.notes.extend(wallet_note(&txs));
    if alt.is_some() {
        card.separate_note = Some(format!(
            "{} transactions, gas up to {} ETH instead of {} ETH; each payment succeeds or fails on its own",
            one_each.len(),
            fmt_eth(alt_fee),
            fmt_eth(max_fee)
        ));
    }
    let ((signed, separate), answer) =
        approve_full(c, (re, &ctx.store_path), &payer, card, |key, ans| {
            match (&alt, ans.separate) {
                (Some((u, _)), true) => sign_all(key, u).map(|s| (s, true)),
                _ => sign_all(key, &main.0).map(|s| (s, false)),
            }
        })?;
    let edits = answer.tags;
    let (outs, nonces) = match (separate, alt) {
        (true, Some((_, n))) => (one_each, n),
        _ => (batched.unwrap_or(one_each), main.1),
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
/// password, through a `config` request); a bare address is a one-off payee with no cap.
pub(super) fn resolve_all(
    req: &PayRequest,
    payer: &Payer,
    store: &Store,
    net: &Network,
) -> Result<Vec<ResolvedTx>, Stop> {
    let mut txs: Vec<ResolvedTx> = Vec::with_capacity(req.payments.len());
    for (i, p) in req.payments.iter().enumerate() {
        // A token payment counts against the caps at its ETH value (D101).
        let token = match req.assets.get(i).map(String::as_str) {
            None | Some("ETH") => None,
            Some(symbol) => Some(token_pay(net, store, symbol, p.amount_wei)?),
        };
        let amount_wei = match &token {
            Some((_, value)) => *value,
            None => p.amount_wei,
        };
        let (address, saved) = match resolve::lookup(&p.payee, &store.data) {
            resolve::Lookup::Saved(p) => (p.address, Some(p)),
            resolve::Lookup::UnknownName(name) => {
                return Err(stop(
                    "unknown_payee",
                    format!("\"{name}\" is not a saved payee; add it first"),
                ));
            }
            resolve::Lookup::UnknownAddress(a) => (a, None),
        };
        if txs.iter().any(|t| t.payee_address == address) {
            return Err(stop(
                "duplicate_payee",
                format!("{address} appears twice in this request"),
            ));
        }
        let mut tx = resolve::build(
            payer,
            address,
            saved.as_ref(),
            amount_wei,
            &store.data,
            net.chain_id,
            store::now(),
        );
        tx.token = token.map(|(t, _)| t);
        txs.push(tx);
    }
    caps::add_request_to_wallet_totals(&mut txs);
    Ok(txs)
}

/// A token payment from the engine's table (D101): the amount in the token's own units and
/// its ETH value at the Uniswap price. An amount the token can't hold exactly, an unknown
/// symbol, or no price refuses the request before anything is shown.
fn token_pay(
    net: &Network,
    store: &Store,
    symbol: &str,
    amount_18: U256,
) -> Result<(crate::types::TokenPay, U256), Stop> {
    let t = tokens::find(net.chain_id, &store.data, symbol)
        .map_err(|e| stop("unknown_token", format!("{e:#}")))?;
    let ten = |n: u8| U256::from(10u64).pow(U256::from(n));
    let units = if t.decimals <= 18 {
        let scale = ten(18 - t.decimals);
        if !(amount_18 % scale).is_zero() {
            return Err(stop(
                "bad_request",
                format!("{symbol} has {} decimals; the amount has more", t.decimals),
            ));
        }
        amount_18 / scale
    } else {
        amount_18.saturating_mul(ten(t.decimals - 18))
    };
    let value = tokens::eth_value(net, &t, units).map_err(|e| {
        stop(
            "unsupported",
            format!("{e:#}; a token payment is refused when it can't be counted against the caps"),
        )
    })?;
    Ok((
        crate::types::TokenPay {
            symbol: t.symbol,
            address: t.address,
            decimals: t.decimals,
            units,
        },
        value,
    ))
}

/// Preflight for a token payment: its token balance, ETH for gas, and the `transfer`'s gas.
fn token_preflight(
    tx: &ResolvedTx,
    t: &crate::types::TokenPay,
    net: &Network,
) -> anyhow::Result<Preflight> {
    let held = tokens::balance(net, t.address, tx.payer_address)?;
    if held < t.units {
        anyhow::bail!(
            "\"{}\" holds {} {}; this payment needs {}",
            tx.payer_name,
            tokens::fmt(held, t.decimals),
            t.symbol,
            tokens::fmt(t.units, t.decimals)
        );
    }
    let ch = crate::batch::chain::Chain {
        net,
        keys: crate::batch::chain::Keys::User,
    };
    let data =
        crate::batch::abi::erc20_call(crate::batch::abi::TRANSFER_SIG, tx.payee_address, t.units);
    Ok(Preflight {
        balance_wei: ch.balance(tx.payer_address)?,
        gas_units: ch.estimate(t.address, &data, U256::ZERO, tx.payer_address)?,
        gas_price_wei: crate::batch::run::max_fee(&ch)?,
    })
}

/// One payment as its own transaction: a plain ETH transfer, or the token's `transfer`.
pub(super) fn single_out(i: usize, tx: &ResolvedTx, pre: &Preflight) -> batch::Out {
    match &tx.token {
        None => batch::Out {
            items: vec![i],
            to: tx.payee_address,
            data: Vec::new(),
            value: tx.amount_wei,
            gas: pre.gas_units,
        },
        Some(t) => batch::Out {
            items: vec![i],
            to: t.address,
            data: crate::batch::abi::erc20_call(
                crate::batch::abi::TRANSFER_SIG,
                tx.payee_address,
                t.units,
            ),
            value: U256::ZERO,
            gas: pre.gas_units,
        },
    }
}

/// Cedar per payment. Payments over a cap need the policy password (never created here).
pub(super) fn override_caps(
    c: &mut Conn,
    re: &str,
    store: &mut Store,
    txs: &mut [ResolvedTx],
) -> Result<(), Stop> {
    let mut over = Vec::new();
    for (i, tx) in txs.iter().enumerate() {
        // A Cedar evaluation error is a denial.
        if !policy::allows(tx, false).map_err(|e| stop("policy_denied", format!("{e:#}")))? {
            if caps::breaches(tx).is_empty() {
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
    let details: Vec<String> = over
        .iter()
        .flat_map(|&i| {
            let tx = &txs[i];
            let who = tx
                .payee_name
                .clone()
                .unwrap_or_else(|| tx.payee_address.to_string());
            caps::breaches(tx).into_iter().map(move |b| {
                let cap = b.kind.label();
                format!(
                    "{who}: {} ETH against a {cap} cap of {} ETH",
                    fmt_eth(b.attempted_wei),
                    fmt_eth(b.cap_wei)
                )
            })
        })
        .collect();
    policy_password(c, re, store, "a payment is over its cap", details)?;
    for &i in &over {
        if !policy::allows(&txs[i], true).map_err(|e| stop("policy_denied", format!("{e:#}")))? {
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
    Ok(())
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

/// The wallet's own caps on the card (D98), when it has any: what they are and the 7-day
/// total from the wallet with this request.
pub(super) fn wallet_note(txs: &[ResolvedTx]) -> Option<String> {
    let t = txs.first()?;
    if t.wallet_tx_cap_wei.is_none() && t.wallet_weekly_cap_wei.is_none() {
        return None;
    }
    let cap = |c: Option<U256>| c.map_or("none".into(), |c| format!("{} ETH", fmt_eth(c)));
    let over = txs.iter().any(|t| {
        t.cap_breaches.iter().any(|b| {
            matches!(
                b.kind,
                crate::types::CapKind::WalletPerTx | crate::types::CapKind::WalletWeekly
            )
        })
    });
    Some(format!(
        "Wallet caps, every payee together: per payment {} · weekly {} · this week with this request {} ETH{}",
        cap(t.wallet_tx_cap_wei),
        cap(t.wallet_weekly_cap_wei),
        fmt_eth(t.wallet_week_total_wei),
        if over {
            " · OVER: allowed with the policy password"
        } else {
            ""
        }
    ))
}

/// The approval card, from resolved data only.
fn card(
    net: &Network,
    payer: &Payer,
    txs: &[ResolvedTx],
    pres: &[Preflight],
    picks: &[tags::Pick],
) -> Card {
    let eth = |w: Option<U256>| w.map(fmt_eth);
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
                amount_eth: fmt_eth(t.amount_wei),
                tx_cap_eth: eth(t.tx_cap_wei),
                weekly_cap_eth: eth(t.weekly_cap_wei),
                week_total_eth: fmt_eth(t.week_total_wei),
                over_cap: !t.cap_breaches.is_empty(),
                tag: p.tag.clone(),
                tag_source: p.source.into(),
                suggested_tag: p.suggested.clone(),
                tag_is_new: p.is_new,
                token_amount: t
                    .token
                    .as_ref()
                    .map(|k| format!("{} {}", tokens::fmt(k.units, k.decimals), k.symbol)),
            })
            .collect(),
        // ETH that leaves the wallet; token payments show their own amounts (D101).
        total_eth: fmt_eth(sum(&|i| match txs[i].token {
            None => txs[i].amount_wei,
            Some(_) => U256::ZERO,
        })),
        max_fee_eth: fmt_eth(sum(&|i| {
            U256::from(pres[i].gas_units).saturating_mul(pres[i].gas_price_wei)
        })),
        tags: Vec::new(),
        files: Vec::new(),
        notes: Vec::new(),
        items: Vec::new(),
        separate_note: None,
    }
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
    at: (&str, &Path),
    payer: &Payer,
    card: Card,
    then: impl FnOnce(&k256::ecdsa::SigningKey) -> Result<T, Stop>,
) -> Result<(T, Vec<TagEdit>), Stop> {
    approve_full(c, at, payer, card, |key, _| then(key)).map(|(t, a)| (t, a.tags))
}

/// What the user changed on an approved card.
#[derive(Debug, Clone, Default)]
pub struct CardAnswer {
    pub tags: Vec<TagEdit>,
    /// Indexes of `card.items` still ticked.
    pub ticked: Vec<usize>,
    /// One transaction per payment (D96); only when the card offered it.
    pub separate: bool,
}

/// `approve_with_key` for a card whose answer shapes what is signed: `then` gets the key
/// and the user's ticks and toggle. A tick outside `card.items`, or `separate` on a card
/// that didn't offer it, is refused; a card with items and none ticked is a decline.
pub fn approve_full<T>(
    c: &mut Conn,
    (re, store): (&str, &Path),
    payer: &Payer,
    card: Card,
    then: impl FnOnce(&k256::ecdsa::SigningKey, &CardAnswer) -> Result<T, Stop>,
) -> Result<(T, CardAnswer), Stop> {
    let defaults: Vec<usize> = (card.items.iter().enumerate())
        .filter(|(_, i)| i.ticked)
        .map(|(n, _)| n)
        .collect();
    let (n_items, offers_separate) = (card.items.len(), card.separate_note.is_some());
    let path = keystore_dir()?.join(&payer.account);
    tries::check(store, "keystore")?;
    for wrong_tries in 0..KEYSTORE_TRIES {
        let prompt = Prompt::Approve {
            card: card.clone(),
            wrong_tries,
        };
        let (password, answer) = match c.ask(re, prompt)? {
            Answer::Secret { secret } => (
                Zeroizing::new(secret),
                CardAnswer {
                    ticked: defaults.clone(),
                    ..CardAnswer::default()
                },
            ),
            Answer::Approve {
                secret,
                tags,
                ticked,
                separate,
            } => {
                let mut ticked = ticked.unwrap_or_else(|| defaults.clone());
                ticked.sort_unstable();
                ticked.dedup();
                if ticked.iter().any(|&i| i >= n_items) {
                    return Err(stop("bad_answer", "a ticked item that isn't on the card"));
                }
                if separate && !offers_separate {
                    return Err(stop(
                        "bad_answer",
                        "this card has no one-per-payment switch",
                    ));
                }
                (
                    Zeroizing::new(secret),
                    CardAnswer {
                        tags,
                        ticked,
                        separate,
                    },
                )
            }
            _ => return Err(stop("declined", "the user declined the payment")),
        };
        if n_items > 0 && answer.ticked.is_empty() {
            return Err(stop("declined", "nothing on the card was left ticked"));
        }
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
        return then(&key, &answer).map(|t| (t, answer));
    }
    Err(stop(
        "wrong_password",
        "three wrong keystore passwords; nothing was sent",
    ))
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
        rows.push(history.reserve(&storage::NewTx {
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
            amount_gwei: caps::amount_gwei(tx.amount_wei).ok(),
            occurred_at: store::now(),
            overridden: !tx.cap_breaches.is_empty(),
            breaches: &tx.cap_breaches,
            tx_cap_wei: tx.tx_cap_wei,
            weekly_cap_wei: tx.weekly_cap_wei,
            week_total_before_wei: tx.week_total_wei.saturating_sub(tx.amount_wei),
            policy_version: storage::POLICY_VERSION,
            approver: c.peer.as_deref(),
            tags: std::slice::from_ref(&pick.tag),
            token: tx.token.as_ref(),
        })?);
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
    let mut watching = !store.data.watchdog_off;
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
        if let Err(e) = cast::publish(net, raw) {
            stopped = true;
            // `cast publish` can fail before or after the node took the transaction. Only a
            // node that says it doesn't hold it makes the payment not sent; otherwise the
            // outcome is unknown, which never frees the cap.
            if let Ok(false) = cast::knows_tx(net, &hash) {
                eprintln!("refused by the node ({e:#}); this and later payments not sent");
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
                let amount = match &t.token {
                    Some(k) => format!("{} {}", tokens::fmt(k.units, k.decimals), k.symbol),
                    None => format!("{} ETH", fmt_eth(t.amount_wei)),
                };
                format!("Paying {who} {amount} ({hash})")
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
            &mut watching,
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
            watch::Waited::Unknown => {
                eprintln!("{hash}: outcome unknown");
                continue;
            }
        };
        let hash = receipt.tx_hash.clone();
        let payees: Vec<_> = o.items.iter().map(|&i| txs[i].payee_address).collect();
        let paid = batch::outcomes(net, &ctx.store_path, &receipt, payer.address, run, &payees);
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
            let (asset, amount) = match &t.token {
                Some(k) => (k.symbol.clone(), tokens::fmt(k.units, k.decimals)),
                None => ("ETH".to_string(), fmt_eth(t.amount_wei)),
            };
            json!({"payee_address": t.payee_address.to_string(), "status": s, "tx_hash": h, "tag": p.tag, "tag_source": p.source, "asset": asset, "amount": amount})
        })
        .collect();
    let sent = status.iter().filter(|(s, _)| *s == "sent").count();
    let data = json!({ "txs": results });
    if status.iter().any(|(s, _)| *s == "unknown") {
        return Err(Stop {
            code: "unknown_outcome",
            message: "a payment may have gone out; it stays pending until reconciled \
                      (`speed up <hash>` or `cancel <hash>` if it is stuck)"
                .into(),
            data,
        });
    }
    if sent < txs.len() {
        return Err(Stop {
            code: "not_sent",
            message: format!("{sent} of {} payments went through", txs.len()),
            data,
        });
    }
    Ok((format!("sent {sent} payment(s)"), data))
}

/// Saved before waiting, so a receipt that comes late is settled by reconcile. A failure
/// is logged: the payment is out, and both entries stay pending (counted) either way.
pub(super) fn record_hash(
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
        };
        let payer = Payer {
            name: "savings".into(),
            address: alloy_primitives::Address::repeat_byte(1),
            account: "savings".into(),
            tx_cap_wei: None,
            weekly_cap_wei: None,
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
