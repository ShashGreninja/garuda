//! daemon-recurring. Recurring payments on the daemon (D85): EIP-7702 mandates that the
//! payer signs once and each payee collects.
//!
//! A `recurring` request becomes one card and one keystore prompt. The approved transaction
//! delegates the payer's account to the shared `MandateExecutor` (a type 4 transaction, the
//! first time) and registers every mandate with `addMandates`. From then on each payee calls
//! `collect` from any wallet, and the money leaves the payer's balance with no further
//! signature. EIP-7702 is used for nothing else on the daemon.
//!
//! Logging: the chain is the record. `scan` (run by reconcile) reads the payer's
//! `MandateAdded`, `MandateChanged` and `CyclePaid` logs and writes the `mandates` and
//! `mandate_events` rows, and one history row plus one ledger entry per collected cycle,
//! the ledger entry dated at the cycle's due date. Reading a log twice changes nothing.

use alloy_primitives::{Address, B256, U256, keccak256};
use anyhow::{Context, anyhow};
use engine_proto::{Card, CardPayment};
use serde_json::{Value, json};

use crate::batch::abi::{self, NewMandate};
use crate::batch::chain::{Chain, Keys, parse_u64};
use crate::batch::mandate::{self, Every};
use crate::batch::run::{describe_code, max_fee};
use crate::input::fmt_eth;
use crate::store::{self, Payer, Store};
use crate::types::{Network, PayRequest, Payment, Receipt, RecurringMethod, RecurringRequest};
use crate::{cast, storage};

use super::conn::{Conn, Outcome, Stop, stop};
use super::{Ctx, autopay, eip7702, pay, sign, tags, watch};

/// Gas an EIP-7702 authorization costs on top of the call (PER_EMPTY_ACCOUNT_COST).
const AUTH_GAS: u64 = 25_000;
/// The revoke transaction: a self-send whose only work is the authorization (as the CLI's).
const REVOKE_GAS: u64 = 150_000;
/// Blocks per `eth_getLogs` call, under the common 10 000-block RPC limit.
const SCAN_SPAN: u64 = 9_000;
const SECS_PER_DAY: u64 = 86_400;

const PAUSE_SIG: &str = "pause(uint256)";
const RESUME_SIG: &str = "resume(uint256,bool)";
const CANCEL_SIG: &str = "cancel(uint256)";
const CANCEL_ALL_SIG: &str = "cancelAll()";
const MANDATE_SIG: &str = "mandate(uint256)";
const COLLECTABLE_SIG: &str = "collectable(uint256)";

pub(super) fn chain(net: &Network) -> Chain<'_> {
    Chain {
        net,
        keys: Keys::User,
    }
}

fn hex0x(b: &[u8]) -> String {
    format!("0x{}", alloy_primitives::hex::encode(b))
}

pub(super) fn scan_key(chain_id: u64, payer: Address) -> String {
    format!("mandate_scan:{chain_id}:{payer:#x}")
}

/// Who approved a payer-signed mandate transaction, kept under its first hash so the scan
/// can log it whichever replacement is mined.
fn tx_key(first_hash: &str) -> String {
    format!("mandate_tx:{first_hash}")
}

/// Cycles of one mandate that can fall in one 7-day window: the most a payee can collect
/// in a week, checked against the weekly cap when the mandate is approved.
fn worst_week(every: Every, count: u32) -> u32 {
    let per_week = match every {
        Every::Days(d) => 7u32.div_ceil(d.max(1)),
        Every::Monthly => 1,
    };
    per_week.min(count)
}

fn every_days(every: Every) -> u32 {
    match every {
        Every::Days(d) => d,
        Every::Monthly => abi::MONTHLY,
    }
}

pub(super) fn describe_every(days: u32) -> String {
    match days {
        0 => "monthly".into(),
        1 => "daily".into(),
        7 => "weekly".into(),
        d => format!("every {d} days"),
    }
}

/// What the payer's account runs now, for a mandate transaction.
enum Code {
    /// Nothing, or the CLI's BatchExecutor: the transaction carries the delegation.
    Delegate { replaces_batch_executor: bool },
    /// Already the MandateExecutor.
    Ours,
}

fn payer_code(ch: &Chain, payer: &Payer) -> Result<Code, Stop> {
    let code = ch.code(payer.address)?;
    if code.is_empty() {
        Ok(Code::Delegate {
            replaces_batch_executor: false,
        })
    } else if code == abi::delegation_code(abi::mandate_executor_address()) {
        Ok(Code::Ours)
    } else if code == abi::delegation_code(abi::executor_address()) {
        Ok(Code::Delegate {
            replaces_batch_executor: true,
        })
    } else {
        Err(stop(
            "unsupported",
            format!(
                "\"{}\" {}; recurring payments need the account to run the engine's MandateExecutor",
                payer.name,
                describe_code(&code)
            ),
        ))
    }
}

/// `eth_estimateGas` for a self-call, with the payer's account (and the executor, if it is
/// not deployed yet) overridden to the code they will have when the transaction runs.
fn estimate_self(
    ch: &Chain,
    payer: Address,
    data: &[u8],
    delegate: bool,
    deploy: bool,
) -> Result<u64, Stop> {
    if !delegate && !deploy {
        return Ok(ch.estimate(payer, data, U256::ZERO, payer)?);
    }
    let exec = abi::mandate_executor_address();
    let mut over = serde_json::Map::new();
    if delegate {
        over.insert(
            format!("{payer:#x}"),
            json!({ "code": hex0x(&abi::delegation_code(exec)) }),
        );
    }
    if deploy {
        over.insert(
            format!("{exec:#x}"),
            json!({ "code": hex0x(&abi::bytes(abi::MANDATE_EXECUTOR_RUNTIME)) }),
        );
    }
    let tx = json!({ "from": payer, "to": payer, "data": hex0x(data) });
    let text = ch.read(&[
        "rpc",
        "eth_estimateGas",
        &tx.to_string(),
        "latest",
        &Value::Object(over).to_string(),
    ])?;
    let gas = parse_u64(text.trim().trim_matches('"'))?;
    Ok(gas + if delegate { AUTH_GAS } else { 0 })
}

/// Room for the state the estimate didn't see (a cold slot, a new mandate's first write).
pub(super) fn with_margin(gas: u64) -> u64 {
    gas + gas / 5 + 10_000
}

/// Transactions approved on one card, in nonce order: built before the prompt, or (a type
/// 4) only once the key exists, because its authorization is signed with it.
pub(super) enum Unsigned {
    Ready(String),
    SetCode {
        to: Address,
        data: Vec<u8>,
        gas: u64,
        delegate_to: Address,
    },
}

pub(super) struct Plan<'a> {
    pub payer: &'a Payer,
    pub nonce: u64,
    pub fee: U256,
    pub tip: U256,
    pub txs: Vec<Unsigned>,
}

impl Plan<'_> {
    pub(super) fn sign_all(
        &self,
        key: &k256::ecdsa::SigningKey,
        chain_id: u64,
    ) -> Result<Vec<String>, Stop> {
        let failed = |e: anyhow::Error| stop("signing_failed", format!("{e:#}"));
        let mut out = Vec::with_capacity(self.txs.len());
        for (i, t) in self.txs.iter().enumerate() {
            let nonce = self.nonce + i as u64;
            let raw = match t {
                Unsigned::Ready(u) => sign::sign(key, u).map_err(failed)?,
                Unsigned::SetCode {
                    to,
                    data,
                    gas,
                    delegate_to,
                } => {
                    // The sender's own nonce is used by the transaction first, so the
                    // authorization is for the one after it.
                    let auth =
                        sign::authorize(key, chain_id, *delegate_to, nonce + 1).map_err(failed)?;
                    let u = sign::unsigned_7702(&sign::SetCode {
                        chain_id,
                        nonce,
                        tip: self.tip,
                        max_fee: self.fee,
                        gas: *gas,
                        to: *to,
                        data,
                        auth: &auth,
                    });
                    let signed = sign::sign(key, &u).map_err(failed)?;
                    let want = vec![(chain_id, *delegate_to, nonce + 1, self.payer.address)];
                    if sign::authorizations(&signed).map_err(failed)? != want {
                        return Err(stop(
                            "signing_failed",
                            "the signed delegation is not the approved one",
                        ));
                    }
                    signed
                }
            };
            out.push(raw);
        }
        Ok(out)
    }
}

/// Broadcasts each signed transaction in order and waits for it, like a payment (D83):
/// saved in `broadcasts` first, so the watchdog can speed it up or cancel it. Stops at the
/// first one that isn't mined successfully.
#[allow(clippy::too_many_arguments)]
pub(super) fn send_all(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    (history, store): (&mut storage::Writer, &Store),
    payer: &Payer,
    raws: &[String],
    what: &[String],
    record: &Value,
) -> Result<Vec<Receipt>, Stop> {
    let net = &ctx.net;
    let mut watching = !store.data.watchdog_off;
    let mut receipts = Vec::with_capacity(raws.len());
    for (n, (raw, what)) in raws.iter().zip(what).enumerate() {
        let hash = cast::raw_tx_hash(raw)?;
        history.add_broadcast(&hash, &hash, "original", raw)?;
        history.set_meta(&tx_key(&hash), &record.to_string())?;
        if let Err(e) = cast::publish(net, raw) {
            if let Ok(false) = cast::knows_tx(net, &hash) {
                history.drop_broadcast(&hash)?;
                return Err(stop("not_sent", format!("{what}: {e:#}")));
            }
            eprintln!("{hash}: may have been sent ({e:#}); kept for reconcile");
        }
        let lines = vec![format!("{what} ({hash})")];
        let behind = raws.len() - n - 1;
        match watch::wait(
            c,
            ctx,
            re,
            history,
            payer,
            &hash,
            &lines,
            behind,
            &mut watching,
        ) {
            watch::Waited::Mined(r, false) if r.success => receipts.push(r),
            watch::Waited::Mined(r, false) => {
                return Err(stop(
                    "not_sent",
                    format!("{what}: {} reverted; nothing changed", r.tx_hash),
                ));
            }
            watch::Waited::Mined(r, true) => {
                return Err(stop(
                    "cancelled",
                    format!("{what}: cancelled by {}; nothing changed", r.tx_hash),
                ));
            }
            watch::Waited::Unknown => {
                return Err(stop(
                    "unknown_outcome",
                    format!(
                        "{what}: {hash} may still be mined; reconcile logs it if it is \
                         (`speed up` or `cancel` it if it is stuck)"
                    ),
                ));
            }
        }
    }
    Ok(receipts)
}

pub(super) fn card(
    net: &Network,
    payer: &Payer,
    balance: U256,
    max_fee: U256,
    notes: Vec<String>,
) -> Card {
    Card {
        network: net.name.into(),
        chain_id: net.chain_id,
        payer_name: payer.name.clone(),
        payer_address: payer.address.to_string(),
        balance_eth: fmt_eth(balance),
        payments: Vec::new(),
        total_eth: "0".into(),
        max_fee_eth: fmt_eth(max_fee),
        tags: Vec::new(),
        files: Vec::new(),
        notes,
        items: Vec::new(),
        separate_note: None,
    }
}

/// The tags a `recurring` card shows, one per new mandate (D99).
pub struct Tagging<'a> {
    pub picks: Vec<tags::Pick>,
    pub txs: &'a [crate::types::ResolvedTx],
    /// Every active tag, for the card's picker.
    pub existing: Vec<String>,
}

/// After the mandates are logged: applies the user's tag changes, creates new tags and
/// links, and saves each mandate's tag, which every cycle it pays then carries (D99).
pub(super) fn finish_tags(
    history: &mut storage::Writer,
    net: &Network,
    payer: &Payer,
    mut t: Tagging,
    edits: &[engine_proto::TagEdit],
    rows: &[storage::MandateRow],
) -> Result<Value, Stop> {
    tags::edit(&mut t.picks, edits, history)?;
    tags::commit(history, &t.picks, t.txs)?;
    let mut out = Vec::new();
    for (p, tx) in t.picks.iter().zip(t.txs) {
        let addr = format!("{:#x}", tx.payee_address);
        if let Some(m) = rows
            .iter()
            .find(|m| m.payee_address.eq_ignore_ascii_case(&addr))
        {
            history.set_mandate_tag(net.chain_id, payer.address, m.mandate_id, &p.tag)?;
            out.push(json!({ "mandate_id": m.mandate_id, "tag": p.tag, "tag_source": p.source }));
        }
    }
    Ok(Value::Array(out))
}

/// A `recurring` request: Cedar per mandate on its worst week, one card, one signature.
pub fn create(c: &mut Conn, ctx: &Ctx, re: &str, req: RecurringRequest, sha256: String) -> Outcome {
    let net = &ctx.net;
    let mut store = Store::open(&ctx.store_path)?;
    store.request = Some(sha256.clone());
    let payer = store.data.payer(&req.payer).cloned().ok_or_else(|| {
        stop(
            "unknown_payer",
            format!("no wallet called \"{}\"; add one first", req.payer),
        )
    })?;
    let file = mandate::from_recurring(&req).map_err(|e| stop("bad_request", format!("{e:#}")))?;
    let today = mandate::today();
    if let Some(m) = file.mandates.iter().find(|m| m.start < today) {
        return Err(stop(
            "bad_request",
            format!(
                "{} starts on {}, before today; a schedule can't pay the past",
                m.id,
                mandate::fmt_day(m.start)
            ),
        ));
    }
    // Same names, same rules as a payment: a saved payee, or a bare address with no cap.
    let as_pay = PayRequest {
        payer: req.payer.clone(),
        payments: req
            .payments
            .iter()
            .map(|p| Payment {
                payee: p.payee.clone(),
                amount_wei: p.amount_wei,
            })
            .collect(),
        tags: Vec::new(),
        assets: Vec::new(),
    };
    let mut txs = pay::resolve_all(&as_pay, &payer, &store, net)?;
    let mut history = storage::Writer::open(&ctx.db_path)?;
    let now = store::now();
    // The wallet's week: what it paid, what its live mandates can still collect, and the
    // worst week of every new mandate together (D98).
    let wallet_worst = (txs.iter().zip(&file.mandates)).fold(U256::ZERO, |s, (tx, m)| {
        let worst = U256::from(worst_week(m.every, m.cycles));
        s.saturating_add(tx.amount_wei.saturating_mul(worst - U256::from(1)))
    });
    let wallet_reserved = history.reserved_wallet(net.chain_id, payer.address, now)?;
    for tx in txs.iter_mut() {
        tx.wallet_week_total_wei = tx
            .wallet_week_total_wei
            .saturating_add(wallet_reserved)
            .saturating_add(wallet_worst);
    }
    for (tx, m) in txs.iter_mut().zip(&file.mandates) {
        // The week counted: what was paid, what live mandates can still collect, and the
        // most this one can take in a week.
        let worst = U256::from(worst_week(m.every, m.cycles));
        tx.week_total_wei = tx
            .week_total_wei
            .saturating_add(history.reserved(net.chain_id, tx.payee_address, now)?)
            .saturating_add(tx.amount_wei.saturating_mul(worst - U256::from(1)));
    }
    pay::override_caps(c, re, &mut store, &mut txs)?;

    // What both methods register and show: resolved data only.
    let list: Vec<NewMandate> = file
        .mandates
        .iter()
        .zip(&txs)
        .map(|(m, t)| NewMandate {
            payee: t.payee_address,
            amount: m.amount_wei,
            cap: m.cap_wei.unwrap_or(m.amount_wei),
            start: m.start as u32,
            every: every_days(m.every),
            count: m.cycles,
        })
        .collect();
    let mut schedule = Vec::new();
    let mut lifetime = U256::ZERO;
    for (m, t) in file.mandates.iter().zip(&txs) {
        let all = m.amount_wei.saturating_mul(U256::from(m.cycles));
        lifetime = lifetime.saturating_add(all);
        let who = t
            .payee_name
            .clone()
            .unwrap_or_else(|| t.payee_address.to_string());
        schedule.push(format!(
            "{who}: {} ETH {}, {} time(s) from {} ({} ETH in all)",
            fmt_eth(m.amount_wei),
            describe_every(every_days(m.every)),
            m.cycles,
            mandate::fmt_day(m.start),
            fmt_eth(all)
        ));
    }
    // Each mandate's tag is decided on the card as a payment's is (D91, D99).
    let picks = tags::defaults(&history, &txs, &req.tags)?;
    let payments: Vec<CardPayment> = txs
        .iter()
        .zip(&picks)
        .map(|(t, p)| CardPayment {
            payee_name: t.payee_name.clone(),
            payee_address: t.payee_address.to_string(),
            saved: t.payee_known,
            amount_eth: fmt_eth(t.amount_wei),
            tx_cap_eth: t.tx_cap_wei.map(fmt_eth),
            weekly_cap_eth: t.weekly_cap_wei.map(fmt_eth),
            week_total_eth: fmt_eth(t.week_total_wei),
            over_cap: !t.cap_breaches.is_empty(),
            tag: p.tag.clone(),
            tag_source: p.source.into(),
            suggested_tag: p.suggested.clone(),
            tag_is_new: p.is_new,
            token_amount: None,
        })
        .collect();
    let tagging = Tagging {
        picks,
        txs: &txs,
        existing: tags::existing(&ctx.db_path)?,
    };
    let record = json!({
        "approver": c.peer,
        "request": sha256,
        "overridden": txs.iter().map(|t| !t.cap_breaches.is_empty()).collect::<Vec<_>>(),
    });
    if req.method == RecurringMethod::BatchPayer {
        return autopay::create(
            c,
            ctx,
            re,
            autopay::Setup {
                payer: &payer,
                mandates: &file.mandates,
                list: &list,
                schedule,
                lifetime,
                payments,
                record,
                deposit_cycles: req.deposit_cycles,
                terms: (req.align_days, req.skip_missed),
                tagging,
            },
            (&mut store, &mut history),
        );
    }

    // D95 and D94: payee-collected mandates need the wallet's 7702 opt-in, and a wallet
    // that batches with 7702 can't take a second delegate.
    eip7702::ensure(
        c,
        re,
        &store,
        &payer.name,
        "recurring payments your payees collect",
    )?;
    eip7702::mandates_allowed(&store, &payer)?;
    let ch = chain(net);
    let exec = abi::mandate_executor_address();
    let exec_code = ch.code(exec)?;
    let deploy = exec_code.is_empty();
    if !deploy && exec_code != abi::bytes(abi::MANDATE_EXECUTOR_RUNTIME) {
        return Err(stop(
            "unsupported",
            format!("{exec} holds code that is not the engine's MandateExecutor"),
        ));
    }
    let code = payer_code(&ch, &payer)?;
    let delegate = matches!(code, Code::Delegate { .. });
    let data = abi::add_mandates_calldata(&list, None);
    let fee = max_fee(&ch)?;
    let tip = cast::priority_fee(net, fee)?;
    let nonce = cast::nonce(net, payer.address)?;
    let mut plan = Plan {
        payer: &payer,
        nonce,
        fee,
        tip,
        txs: Vec::new(),
    };
    let mut gas_total = 0u64;
    let mut what = Vec::new();
    if deploy {
        let calldata = abi::mandate_executor_deploy_calldata();
        let gas = with_margin(ch.estimate(
            abi::CREATE2_DEPLOYER,
            &calldata,
            U256::ZERO,
            payer.address,
        )?);
        plan.txs.push(Unsigned::Ready(cast::mktx_call(
            net,
            payer.address,
            Some(abi::CREATE2_DEPLOYER),
            &calldata,
            U256::ZERO,
            gas,
            fee,
            tip,
            nonce,
        )?));
        gas_total += gas;
        what.push("Deploying the MandateExecutor".to_string());
    }
    let gas = with_margin(
        estimate_self(&ch, payer.address, &data, delegate, deploy)
            .map_err(|e| stop("preflight_failed", e.message))?,
    );
    plan.txs.push(if delegate {
        Unsigned::SetCode {
            to: payer.address,
            data: data.clone(),
            gas,
            delegate_to: exec,
        }
    } else {
        Unsigned::Ready(cast::mktx_call(
            net,
            payer.address,
            Some(payer.address),
            &data,
            U256::ZERO,
            gas,
            fee,
            tip,
            nonce + plan.txs.len() as u64,
        )?)
    });
    gas_total += gas;
    what.push(format!("Setting up {} recurring payment(s)", list.len()));
    let max_cost = U256::from(gas_total).saturating_mul(fee);
    let balance = ch.balance(payer.address)?;
    if balance < max_cost {
        return Err(stop(
            "preflight_failed",
            format!(
                "\"{}\" has {} ETH; setting this up can cost {} ETH in gas",
                payer.name,
                fmt_eth(balance),
                fmt_eth(max_cost)
            ),
        ));
    }

    // The card: resolved data only.
    let mut notes = vec![
        "Nothing is paid now. Each payee collects the payments below as they fall due, without asking you again.".to_string(),
    ];
    notes.extend(schedule);
    notes.push(format!(
        "{} ETH over the whole schedule. Pause or cancel any time (`mandates`).",
        fmt_eth(lifetime)
    ));
    if let Code::Delegate {
        replaces_batch_executor,
    } = code
    {
        notes.push(format!(
            "This wallet will run the engine's MandateExecutor ({exec}) through an EIP-7702 delegation, so payees can collect. Only you can add, pause or cancel; `revoke mandates` removes it."
        ));
        if replaces_batch_executor {
            notes.push("It replaces the wallet's BatchExecutor delegation (CLI batching).".into());
        }
    }
    if deploy {
        notes.push(
            "First on this network: one more transaction deploys the shared MandateExecutor."
                .into(),
        );
    }
    let mut card = card(net, &payer, balance, max_cost, notes);
    card.total_eth = fmt_eth(lifetime);
    card.payments = payments;
    card.tags = tagging.existing.clone();
    let (raws, edits) = pay::approve_tagged(c, (re, &ctx.store_path), &payer, card, |key| {
        plan.sign_all(key, net.chain_id)
    })?;

    // From here the scan can find the mandates even if this request never sees a receipt.
    let key = scan_key(net.chain_id, payer.address);
    if history.meta(&key)?.is_none() {
        let head = ch.block_number()?;
        history.set_meta(&key, &head.to_string())?;
    }
    let receipts = send_all(
        c,
        ctx,
        re,
        (&mut history, &store),
        &payer,
        &raws,
        &what,
        &record,
    )?;
    let setup = receipts
        .last()
        .map(|r| r.tx_hash.clone())
        .unwrap_or_default();
    scan(net, &mut store, &mut history)?;
    let rows: Vec<_> = history
        .mandates(net.chain_id, Some(&format!("{:#x}", payer.address)))?
        .into_iter()
        .filter(|m| m.created_tx_hash.as_deref() == Some(setup.as_str()))
        .collect();
    if rows.len() != list.len() {
        return Err(stop(
            "unknown_outcome",
            format!(
                "{setup} was mined but {} of {} mandates are logged; reconcile retries",
                rows.len(),
                list.len()
            ),
        ));
    }
    let tagged = finish_tags(&mut history, net, &payer, tagging, &edits, &rows)?;
    let ids: Vec<u64> = rows.iter().map(|m| m.mandate_id).collect();
    Ok((
        format!(
            "{} recurring payment(s) set up (ids {}); payees can collect as they fall due",
            ids.len(),
            ids.iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        json!({ "tx_hash": setup, "mandates": rows, "tags": tagged }),
    ))
}

/// A lifecycle change the payer signs.
pub enum Op {
    Pause(u64),
    Resume(u64, bool),
    Cancel(u64),
    Revoke,
}

/// A change to some mandates of one wallet (the `mandate` intent, or one typed command).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Pause,
    /// `true`: cycles that fell due while paused can be collected too.
    Resume(bool),
    Cancel,
}

impl Action {
    /// The states a mandate must be in for this change.
    fn from(self) -> &'static [&'static str] {
        match self {
            Action::Pause => &["active"],
            Action::Resume(_) => &["paused"],
            Action::Cancel => &["active", "paused"],
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Action::Pause => "Pause",
            Action::Resume(_) => "Resume",
            Action::Cancel => "Cancel",
        }
    }

    fn call(self, id: u64) -> Vec<u8> {
        match self {
            Action::Pause => abi::mandate_call(PAUSE_SIG, id, None),
            Action::Resume(missed) => abi::mandate_call(RESUME_SIG, id, Some(missed)),
            Action::Cancel => abi::mandate_call(CANCEL_SIG, id, None),
        }
    }

    fn note(self) -> &'static str {
        match self {
            Action::Pause => "The payee can't collect a paused mandate until you resume it.",
            Action::Resume(true) => {
                "Payments that fell due while it was paused can be collected too."
            }
            Action::Resume(false) => {
                "Payments that fell due while it was paused are skipped for good."
            }
            Action::Cancel => "Cancelling is for good. Payments already collected stay paid.",
        }
    }
}

/// How a request names a mandate: its id, or its payee (an address from the saved payee
/// list or the request, and the name as said, matched against the mandate's payee name).
#[derive(Debug, Clone, PartialEq)]
pub enum MandateRef {
    Id(u64),
    Payee {
        label: String,
        address: Option<Address>,
    },
}

/// Pause, resume, cancel one mandate (a typed command), or cancel all and remove the
/// delegation, on a card.
pub fn change(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    store: &mut Store,
    payer_name: &str,
    op: Op,
) -> Outcome {
    let (action, id) = match op {
        Op::Pause(id) => (Action::Pause, id),
        Op::Resume(id, missed) => (Action::Resume(missed), id),
        Op::Cancel(id) => (Action::Cancel, id),
        Op::Revoke => return revoke(c, ctx, re, store, payer_name),
    };
    change_many(c, ctx, re, store, payer_name, action, &[MandateRef::Id(id)])
}

fn mandate_label(m: &storage::MandateRow) -> String {
    format!(
        "{} ({}) {} ETH {}",
        m.payee_name.as_deref().unwrap_or("payee"),
        m.payee_address,
        fmt_eth(U256::from_str_radix(&m.amount_atomic, 10).unwrap_or_default()),
        describe_every(m.every_days)
    )
}

/// Applies `action` to every mandate `refs` names, on one card and one keystore password
/// (D97). A ref matching one mandate is ticked on the card; a payee with several mandates
/// lists each unticked, for the user to tick. Each mandate is one transaction: a self-call
/// for a 7702 mandate, a call to the RecurringPayer for a deposit one (D87).
pub fn change_many(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    store: &mut Store,
    payer_name: &str,
    action: Action,
    refs: &[MandateRef],
) -> Outcome {
    let net = &ctx.net;
    let payer = store.data.payer(payer_name).cloned().ok_or_else(|| {
        stop(
            "unknown_payer",
            format!("no wallet called \"{payer_name}\""),
        )
    })?;
    let mut history = storage::Writer::open(&ctx.db_path)?;
    // Logged changes first, so the refusals below see the chain's latest.
    scan(net, store, &mut history)?;
    let mine = history.mandates(net.chain_id, Some(&format!("{:#x}", payer.address)))?;
    let ok = action.from();
    // (mandate, ticked by default)
    let mut picked: Vec<(storage::MandateRow, bool)> = Vec::new();
    for r in refs {
        let found: Vec<&storage::MandateRow> = match r {
            MandateRef::Id(id) => {
                let m = mine.iter().find(|m| m.mandate_id == *id).ok_or_else(|| {
                    stop(
                        "not_found",
                        format!("\"{}\" has no mandate {id}", payer.name),
                    )
                })?;
                if !ok.contains(&m.status.as_str()) {
                    return Err(stop("bad_request", format!("mandate {id} is {}", m.status)));
                }
                vec![m]
            }
            MandateRef::Payee { label, address } => {
                let hit: Vec<_> = mine
                    .iter()
                    .filter(|m| ok.contains(&m.status.as_str()))
                    .filter(|m| {
                        address.is_some_and(|a| {
                            m.payee_address.eq_ignore_ascii_case(&format!("{a:#x}"))
                        }) || m
                            .payee_name
                            .as_deref()
                            .is_some_and(|n| n.eq_ignore_ascii_case(label))
                    })
                    .collect();
                if hit.is_empty() {
                    return Err(stop(
                        "not_found",
                        format!(
                            "\"{}\" has no {} mandate for {label}",
                            payer.name,
                            ok.join(" or ")
                        ),
                    ));
                }
                hit
            }
        };
        let alone = found.len() == 1;
        for m in found {
            match picked
                .iter_mut()
                .find(|(p, _)| p.mandate_id == m.mandate_id)
            {
                // Named twice: ticked if either names it alone.
                Some((_, t)) => *t |= alone,
                None => picked.push((m.clone(), alone)),
            }
        }
    }
    let ch = chain(net);
    let mut targets = Vec::with_capacity(picked.len());
    for (m, _) in &picked {
        targets.push(match &m.contract_address {
            Some(a) => a.parse::<Address>().map_err(|_| {
                stop(
                    "bad_request",
                    format!("mandate contract {a} is not an address"),
                )
            })?,
            None => payer.address,
        });
    }
    if targets.contains(&payer.address) && !matches!(payer_code(&ch, &payer)?, Code::Ours) {
        return Err(stop(
            "not_found",
            format!("\"{}\" has no recurring payments set up", payer.name),
        ));
    }
    let mut gases = Vec::with_capacity(picked.len());
    for ((m, _), to) in picked.iter().zip(&targets) {
        let data = action.call(m.mandate_id);
        gases.push(with_margin(ch.estimate(
            *to,
            &data,
            U256::ZERO,
            payer.address,
        )?));
    }
    let fee = max_fee(&ch)?;
    let tip = cast::priority_fee(net, fee)?;
    let gas_total: u64 = gases.iter().sum();
    let balance = ch.balance(payer.address)?;
    let mut notes = vec![
        format!(
            "{} {} recurring payment(s), one transaction each.",
            action.verb(),
            picked.len()
        ),
        action.note().into(),
    ];
    if picked.iter().any(|(_, t)| !t) {
        notes.push(
            "A payee named in the request has several mandates: tick the ones to change.".into(),
        );
    }
    let mut card = card(
        net,
        &payer,
        balance,
        U256::from(gas_total).saturating_mul(fee),
        notes,
    );
    card.items = picked
        .iter()
        .map(|(m, t)| engine_proto::CardItem {
            text: format!(
                "{} mandate {}: {}",
                action.verb(),
                m.mandate_id,
                mandate_label(m)
            ),
            ticked: *t,
        })
        .collect();
    let (mut whats, mut changed) = (Vec::new(), Vec::new());
    let (raws, _) = pay::approve_full(c, (re, &ctx.store_path), &payer, card, |key, ans| {
        let nonce = cast::nonce(net, payer.address)?;
        let mut raws = Vec::with_capacity(ans.ticked.len());
        for (n, &i) in ans.ticked.iter().enumerate() {
            let id = picked[i].0.mandate_id;
            let u = cast::mktx_call(
                net,
                payer.address,
                Some(targets[i]),
                &action.call(id),
                U256::ZERO,
                gases[i],
                fee,
                tip,
                nonce + n as u64,
            )?;
            raws.push(sign::sign(key, &u).map_err(|e| stop("signing_failed", format!("{e:#}")))?);
            whats.push(format!("{} mandate {id}", action.verb()));
            changed.push(id);
        }
        Ok(raws)
    })?;
    let record = json!({ "approver": c.peer });
    let receipts = send_all(
        c,
        ctx,
        re,
        (&mut history, store),
        &payer,
        &raws,
        &whats,
        &record,
    )?;
    scan(net, store, &mut history)?;
    let hashes: Vec<&str> = receipts.iter().map(|r| r.tx_hash.as_str()).collect();
    Ok((
        format!(
            "{} mandate(s) changed ({})",
            changed.len(),
            hashes.join(", ")
        ),
        json!({
            "tx_hash": hashes.last().copied().unwrap_or_default(),
            "tx_hashes": hashes,
            "changed": changed,
            "mandates": history.mandates(net.chain_id, Some(&format!("{:#x}", payer.address)))?,
        }),
    ))
}

/// Cancels every mandate of the wallet, then removes its EIP-7702 delegation: two
/// transactions on one card.
fn revoke(c: &mut Conn, ctx: &Ctx, re: &str, store: &mut Store, payer_name: &str) -> Outcome {
    let net = &ctx.net;
    let payer = store.data.payer(payer_name).cloned().ok_or_else(|| {
        stop(
            "unknown_payer",
            format!("no wallet called \"{payer_name}\""),
        )
    })?;
    let mut history = storage::Writer::open(&ctx.db_path)?;
    scan(net, store, &mut history)?;
    // Deposit mandates live in the RecurringPayer, which a revoke doesn't touch.
    let mine: Vec<storage::MandateRow> = history
        .mandates(net.chain_id, Some(&format!("{:#x}", payer.address)))?
        .into_iter()
        .filter(|m| m.contract_address.is_none())
        .collect();
    let ch = chain(net);
    if !matches!(payer_code(&ch, &payer)?, Code::Ours) {
        return Err(stop(
            "not_found",
            format!("\"{}\" has no recurring payments set up", payer.name),
        ));
    }
    let data = abi::selector(CANCEL_ALL_SIG).to_vec();
    let mut notes = vec![
        "Cancel every recurring payment of this wallet, then remove its EIP-7702 delegation (two transactions).".to_string(),
    ];
    for m in mine
        .iter()
        .filter(|m| matches!(m.status.as_str(), "active" | "paused"))
    {
        notes.push(format!("Mandate {}: {}", m.mandate_id, mandate_label(m)));
    }
    let fee = max_fee(&ch)?;
    let tip = cast::priority_fee(net, fee)?;
    let nonce = cast::nonce(net, payer.address)?;
    let gas = with_margin(ch.estimate(payer.address, &data, U256::ZERO, payer.address)?);
    let plan = Plan {
        payer: &payer,
        nonce,
        fee,
        tip,
        txs: vec![
            Unsigned::Ready(cast::mktx_call(
                net,
                payer.address,
                Some(payer.address),
                &data,
                U256::ZERO,
                gas,
                fee,
                tip,
                nonce,
            )?),
            Unsigned::SetCode {
                to: payer.address,
                data: Vec::new(),
                gas: REVOKE_GAS,
                delegate_to: Address::ZERO,
            },
        ],
    };
    let whats = [
        "Cancelling every mandate".to_string(),
        "Removing the EIP-7702 delegation".to_string(),
    ];
    let max_cost = U256::from(gas + REVOKE_GAS).saturating_mul(fee);
    let balance = ch.balance(payer.address)?;
    let card = card(net, &payer, balance, max_cost, notes);
    let raws = pay::approve_with_key(c, (re, &ctx.store_path), &payer, card, |key| {
        plan.sign_all(key, net.chain_id)
    })?;
    let record = json!({ "approver": c.peer });
    let receipts = send_all(
        c,
        ctx,
        re,
        (&mut history, store),
        &payer,
        &raws,
        &whats,
        &record,
    )?;
    scan(net, store, &mut history)?;
    let hash = receipts
        .last()
        .map(|r| r.tx_hash.clone())
        .unwrap_or_default();
    let at = store::now();
    let cost = receipts.last().map(gas_cost);
    for m in &mine {
        history.mandate_event(
            (net.chain_id, &m.payer_address),
            m.mandate_id,
            "revoked",
            &hash,
            cost,
            c.peer.as_deref(),
            at,
        )?;
    }
    if !ch.code(payer.address)?.is_empty() {
        return Err(stop(
            "unknown_outcome",
            format!("{hash} was mined but the wallet still has code"),
        ));
    }
    Ok((
        format!(
            "every mandate of \"{}\" cancelled and the delegation removed",
            payer.name
        ),
        json!({ "tx_hash": hash }),
    ))
}
pub(super) fn gas_cost(r: &Receipt) -> U256 {
    U256::from(r.gas_used).saturating_mul(r.gas_price_wei.unwrap_or_default())
}

/// One log from `eth_getLogs`.
struct ChainLog {
    topics: Vec<B256>,
    data: Vec<u8>,
    block: u64,
    block_hash: String,
    tx_hash: String,
}

fn logs(ch: &Chain, holder: Address, from: u64, to: u64) -> anyhow::Result<Vec<ChainLog>> {
    let topics: Vec<String> = [
        abi::MANDATE_ADDED_SIG,
        abi::MANDATE_CHANGED_SIG,
        abi::CYCLE_PAID_SIG,
        abi::CYCLE_UNPAID_SIG,
        abi::DEPOSITED_SIG,
        abi::WITHDRAWN_SIG,
        abi::EXECUTOR_SET_SIG,
    ]
    .iter()
    .map(|s| keccak256(s.as_bytes()).to_string())
    .collect();
    let filter = json!({
        "address": holder,
        "fromBlock": format!("{from:#x}"),
        "toBlock": format!("{to:#x}"),
        "topics": [topics],
    });
    let text = ch.read(&["rpc", "eth_getLogs", &filter.to_string()])?;
    let v: Value = serde_json::from_str(&text).context("eth_getLogs is not JSON")?;
    let list = v
        .as_array()
        .ok_or_else(|| anyhow!("eth_getLogs returned {v}"))?;
    list.iter()
        .map(|l| {
            let s = |k: &str| {
                l.get(k)
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("log has no {k}"))
            };
            Ok(ChainLog {
                topics: l
                    .get("topics")
                    .and_then(Value::as_array)
                    .ok_or_else(|| anyhow!("log has no topics"))?
                    .iter()
                    .map(|t| Ok(t.as_str().unwrap_or("").parse::<B256>()?))
                    .collect::<anyhow::Result<_>>()?,
                data: alloy_primitives::hex::decode(s("data")?)?,
                block: parse_u64(s("blockNumber")?)?,
                block_hash: s("blockHash")?.to_string(),
                tx_hash: s("transactionHash")?.to_string(),
            })
        })
        .collect()
}

/// Word `i` of ABI data, as a number (a malformed log reads as zero and is refused later).
pub(super) fn word(data: &[u8], i: usize) -> U256 {
    data.get(i * 32..i * 32 + 32)
        .map(U256::from_be_slice)
        .unwrap_or_default()
}

pub(super) fn small(v: U256) -> u64 {
    u64::try_from(v).unwrap_or(u64::MAX)
}

/// Reads every mandate holder's logs since the last scan and logs what they say. Holders
/// are the wallets a mandate transaction was signed for and their RecurringPayer contracts
/// (`mandate_scan:` keys); a contract's rows are logged under its wallet (`rp:` keys, D87).
/// Returns how many cycles were newly logged.
pub fn scan(
    net: &Network,
    store: &mut Store,
    history: &mut storage::Writer,
) -> anyhow::Result<usize> {
    let ch = chain(net);
    let prefix = format!("mandate_scan:{}:", net.chain_id);
    let payers = history.meta_like(&prefix)?;
    if payers.is_empty() {
        return Ok(0);
    }
    let owners = autopay::owners(history, net.chain_id)?;
    let latest = ch.block_number()?;
    let mut cycles = 0;
    for (key, done) in payers {
        let holder: Address = key[prefix.len()..].parse()?;
        let payer = owners.get(&holder).copied().unwrap_or(holder);
        let mut from = done.parse::<u64>()? + 1;
        while from <= latest {
            let to = latest.min(from + SCAN_SPAN - 1);
            let found = logs(&ch, holder, from, to)?;
            let mut times = std::collections::HashMap::new();
            let mut nth = std::collections::HashMap::<String, usize>::new();
            for l in &found {
                if let std::collections::hash_map::Entry::Vacant(e) = times.entry(l.block) {
                    let t = parse_u64(&ch.read(&[
                        "block",
                        &l.block.to_string(),
                        "--field",
                        "timestamp",
                    ])?)?;
                    e.insert(t);
                }
                cycles += apply(
                    net,
                    store,
                    history,
                    (payer, holder),
                    l,
                    times[&l.block],
                    &mut nth,
                )?;
            }
            store.save()?;
            history.set_meta(&key, &to.to_string())?;
            from = to + 1;
        }
    }
    Ok(cycles)
}

/// What one payer-signed transaction's record (`tx_key`) says, if this daemon sent it.
fn record_of(history: &storage::Writer, hash: &str) -> anyhow::Result<Value> {
    let first = history
        .broadcasts(hash)?
        .map(|(first, _)| first)
        .unwrap_or_else(|| hash.to_string());
    Ok(history
        .meta(&tx_key(&first))?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null))
}

fn apply(
    net: &Network,
    store: &mut Store,
    history: &mut storage::Writer,
    (payer, holder): (Address, Address),
    l: &ChainLog,
    time: u64,
    nth: &mut std::collections::HashMap<String, usize>,
) -> anyhow::Result<usize> {
    let payer_hex = format!("{payer:#x}");
    let key = (net.chain_id, payer_hex.as_str());
    let Some(topic) = l.topics.first() else {
        return Ok(0);
    };
    // RecurringPayer's own events: about the contract, not one mandate (mandate id 0).
    let contract_event = [
        (abi::DEPOSITED_SIG, "deposit", Some(word(&l.data, 0))),
        (abi::WITHDRAWN_SIG, "withdraw", Some(word(&l.data, 0))),
        (abi::EXECUTOR_SET_SIG, "executor", None),
    ]
    .into_iter()
    .find(|(sig, _, _)| *topic == keccak256(sig.as_bytes()));
    if let Some((_, kind, amount)) = contract_event {
        history.payer_event(key, 0, kind, &l.tx_hash, None, amount, time)?;
        return Ok(0);
    }
    let Some(id) = l.topics.get(1) else {
        return Ok(0);
    };
    let id = small(U256::from_be_bytes(id.0));
    if *topic == keccak256(abi::CYCLE_UNPAID_SIG.as_bytes()) {
        eprintln!(
            "{}: mandate {id} cycle {} could not be paid ({})",
            l.tx_hash,
            small(word(&l.data, 0)),
            if small(word(&l.data, 2)) == 1 {
                "the deposit is short"
            } else {
                "the payee refused it"
            }
        );
        history.payer_event(key, id, "unpaid", &l.tx_hash, None, None, time)?;
        return Ok(0);
    }
    let payer_name = store
        .data
        .payers
        .iter()
        .find(|p| p.address == payer)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| payer_hex.clone());
    if *topic == keccak256(abi::MANDATE_ADDED_SIG.as_bytes()) {
        let payee = Address::from_word(*l.topics.get(2).unwrap_or(&B256::ZERO));
        let rec = record_of(history, &l.tx_hash)?;
        // Mandates in one transaction are logged in request order.
        let i = {
            let n = nth.entry(l.tx_hash.clone()).or_insert(0);
            *n += 1;
            *n - 1
        };
        let receipt = cast::receipt(net, &l.tx_hash).ok();
        let row = storage::MandateRow {
            chain_id: net.chain_id,
            payer_address: payer_hex.clone(),
            mandate_id: id,
            payer_wallet_name: payer_name,
            payee_address: format!("{payee:#x}"),
            payee_name: store.data.payee_by_address(payee).map(|p| p.name.clone()),
            amount_atomic: word(&l.data, 0).to_string(),
            cap_atomic: word(&l.data, 1).to_string(),
            start_day: small(word(&l.data, 2)) as i64,
            every_days: small(word(&l.data, 3)) as u32,
            count: small(word(&l.data, 4)) as u32,
            status: "active".into(),
            overridden: rec["overridden"][i].as_bool().unwrap_or(false),
            request_sha256: rec["request"].as_str().map(str::to_string),
            approver: rec["approver"].as_str().map(str::to_string),
            created_at: time as i64,
            created_tx_hash: Some(l.tx_hash.clone()),
            contract_address: (holder != payer).then(|| format!("{holder:#x}")),
        };
        history.add_mandate(&row)?;
        // The setup's gas, shared by the mandates it created.
        let n = rec["overridden"].as_array().map_or(1, |a| a.len().max(1));
        let cost = receipt.as_ref().map(|r| gas_cost(r) / U256::from(n));
        history.mandate_event(
            key,
            id,
            "created",
            &l.tx_hash,
            cost,
            row.approver.as_deref(),
            time,
        )?;
        return Ok(0);
    }
    if *topic == keccak256(abi::MANDATE_CHANGED_SIG.as_bytes()) {
        let kind = match small(word(&l.data, 0)) {
            1 => "paused",
            2 => "resumed",
            3 => "cancelled",
            _ => return Ok(0),
        };
        let rec = record_of(history, &l.tx_hash)?;
        let cost = cast::receipt(net, &l.tx_hash).ok().map(|r| gas_cost(&r));
        history.mandate_event(
            key,
            id,
            kind,
            &l.tx_hash,
            cost,
            rec["approver"].as_str(),
            time,
        )?;
        return Ok(0);
    }
    if *topic == keccak256(abi::CYCLE_PAID_SIG.as_bytes()) {
        let Some(m) = history
            .mandates(net.chain_id, Some(&payer_hex))?
            .into_iter()
            .find(|m| m.mandate_id == id)
        else {
            eprintln!(
                "{}: a cycle of mandate {id} that isn't logged; skipped",
                l.tx_hash
            );
            return Ok(0);
        };
        let cycle = small(word(&l.data, 0)) as u32;
        let due_day = small(word(&l.data, 1)) as i64;
        let amount = word(&l.data, 2);
        let row = history.record_cycle(&storage::Cycle {
            mandate: &m,
            network_name: net.name,
            cycle,
            due_day,
            amount_wei: amount,
            tx_hash: &l.tx_hash,
            block_number: l.block,
            block_hash: Some(&l.block_hash),
            block_time: time,
        })?;
        let payee: Address = m.payee_address.parse()?;
        let payer: Address = m.payer_address.parse()?;
        let added = store.add_cycle(
            (net.chain_id, payer),
            payee,
            amount,
            due_day as u64 * SECS_PER_DAY,
            &l.tx_hash,
            (m.overridden, m.request_sha256.clone()),
            &row,
        );
        return Ok(added as usize);
    }
    Ok(0)
}

/// `Query::Mandates`: the logged mandates of this chain with their state on chain.
pub fn list(ctx: &Ctx) -> anyhow::Result<Value> {
    let ch = chain(&ctx.net);
    let rows = storage::Reader::open(&ctx.db_path)?.mandates(ctx.net.chain_id, None)?;
    let out: Vec<Value> = rows
        .iter()
        .map(|m| {
            // The contract holding it: the delegated wallet, or its RecurringPayer (D87).
            let holder: Address = m
                .contract_address
                .as_deref()
                .unwrap_or(&m.payer_address)
                .parse()
                .unwrap_or_default();
            let call = |sig: &str| {
                ch.call(holder, &abi::mandate_call(sig, m.mandate_id, None))
                    .ok()
            };
            // `mandate(id)`: the struct's nine words; `paid` is the seventh.
            let onchain = call(MANDATE_SIG).filter(|d| d.len() >= 9 * 32);
            let paid = onchain.as_ref().map(|d| small(word(d, 6)) as u32);
            let now = call(if m.contract_address.is_some() {
                abi::DUE_NOW_SIG
            } else {
                COLLECTABLE_SIG
            })
            .filter(|d| d.len() >= 64);
            let amount = U256::from_str_radix(&m.amount_atomic, 10).unwrap_or_default();
            let live = matches!(m.status.as_str(), "active" | "paused");
            let next = paid
                .filter(|p| live && *p < m.count)
                .map(|p| mandate::fmt_day(m.due_day(p)));
            json!({
                "payer": m.payer_wallet_name,
                "payer_address": m.payer_address,
                "id": m.mandate_id,
                "method": if m.contract_address.is_some() { "batch_payer" } else { "7702" },
                "contract": m.contract_address,
                "payee": m.payee_name,
                "payee_address": m.payee_address,
                "amount_eth": fmt_eth(amount),
                "every": describe_every(m.every_days),
                "start": mandate::fmt_day(m.start_day),
                "count": m.count,
                "status": m.status,
                "paid": paid,
                "collectable_now": now.as_ref().map(|d| small(word(d, 0))),
                "collectable_eth": now.as_ref().map(|d| fmt_eth(word(d, 1))),
                "next_due": next,
            })
        })
        .collect();
    Ok(json!({
        "chain_id": ctx.net.chain_id,
        "mandates": out,
        "deposits": autopay::wallets(ctx, &rows)?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worst_week_counts_every_cycle_a_week_can_hold() {
        assert_eq!(worst_week(Every::Days(1), 30), 7);
        assert_eq!(worst_week(Every::Days(1), 3), 3);
        assert_eq!(worst_week(Every::Days(3), 30), 3);
        assert_eq!(worst_week(Every::Days(7), 30), 1);
        assert_eq!(worst_week(Every::Days(10), 30), 1);
        assert_eq!(worst_week(Every::Monthly, 12), 1);
    }
}
