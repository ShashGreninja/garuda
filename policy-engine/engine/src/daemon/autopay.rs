//! daemon-recurring commit 2. Recurring payments paid from a deposit (D87, D88): a
//! `recurring` request with `method: "batch_payer"`.
//!
//! The payer approves one card: it deploys the payer's own `RecurringPayer` with the
//! mandates and the deposit (or adds them to the one it has) and sends the engine's executor
//! key a gas budget. From then on `tick`, run by reconcile every few minutes, has the
//! executor call `runDue` for every mandate with a cycle due, with no prompt. The executor
//! can do nothing else: no new mandates, no withdrawal, no other payee or amount.
//!
//! The executor key (D88) is the one key the engine creates. It is a Foundry keystore per
//! payer under `executors/`, beside the store, encrypted with a random password kept in the
//! same 0600 directory, so the daemon can sign runs unattended. It holds gas money only.
//!
//! Logging is commit 1's: the contract emits the same `CyclePaid` events, and the scan writes
//! one history row and one ledger entry per cycle, under the wallet. Each run's gas is a
//! `run` row in `mandate_events`; a cycle a run couldn't pay is an `unpaid` row.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use alloy_primitives::{Address, U256};
use anyhow::{Context, anyhow};
use engine_proto::CardPayment;
use k256::ecdsa::SigningKey;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::batch::abi::{self, NewMandate};
use crate::batch::mandate::{self, Mandate};
use crate::batch::plan;
use crate::batch::profile;
use crate::batch::run::{DEFAULT_BLOCK_SHARE_PCT, max_fee};
use crate::batch::state::{self, State};
use crate::input::fmt_eth;
use crate::store::{self, Payer, Store};
use crate::types::Network;
use crate::{cast, storage};

use super::conn::{Conn, Outcome, Stop, stop};
use super::recurring::{
    Plan, Unsigned, card, chain, gas_cost, scan, scan_key, send_all, small, with_margin, word,
};
use super::{Ctx, pay, sign};

/// What one `runDue` costs the executor, from `test_run_gas` in
/// `contracts/test/RecurringPayer.t.sol` (52 680 for one cycle, 9 862 per extra cycle),
/// rounded up: the transaction, then each cycle as if it were a mandate of its own.
const RUN_TX_GAS: u64 = 21_000;
const RUN_CYCLE_GAS: u64 = 60_000;
/// A run not mined after this long is re-sent at higher fees (the executor has no one to ask).
const STUCK_SECS: u64 = 600;
/// How long `tick` waits for a run it just sent (250 ms a try).
const RECEIPT_TRIES: u32 = 40;
const EXECUTOR_SIG: &str = "executor()";

/// `rp:<chain>:<wallet>` = the wallet's RecurringPayer.
fn contract_key(chain_id: u64, payer: Address) -> String {
    format!("rp:{chain_id}:{payer:#x}")
}

/// `rp_run:<chain>:<wallet>`: the executor's runs not yet mined.
fn run_key(chain_id: u64, payer: Address) -> String {
    format!("rp_run:{chain_id}:{payer:#x}")
}

/// `rp_short:<chain>:<wallet>`: the day and deposit of the last run that found it short, so
/// a short deposit is reported once a day, not every few minutes at the executor's expense.
fn short_key(chain_id: u64, payer: Address) -> String {
    format!("rp_short:{chain_id}:{payer:#x}")
}

/// Each RecurringPayer of this chain and the wallet that owns it.
pub fn owners(
    history: &storage::Writer,
    chain_id: u64,
) -> anyhow::Result<HashMap<Address, Address>> {
    contracts(&history.meta_like(&format!("rp:{chain_id}:"))?)
        .map(|v| v.into_iter().map(|(w, c)| (c, w)).collect())
}

fn contracts(rows: &[(String, String)]) -> anyhow::Result<Vec<(Address, Address)>> {
    rows.iter()
        .map(|(k, v)| {
            let wallet = k.rsplit(':').next().unwrap_or_default().parse()?;
            Ok((wallet, v.parse()?))
        })
        .collect()
}

fn contract_of(
    history: &storage::Writer,
    chain_id: u64,
    payer: Address,
) -> anyhow::Result<Option<Address>> {
    history
        .meta(&contract_key(chain_id, payer))?
        .map(|v| {
            v.parse()
                .context("a recorded RecurringPayer is not an address")
        })
        .transpose()
}

// ---- The executor key (D88) ----

fn executors_dir(store_path: &Path) -> PathBuf {
    store_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("executors")
}

fn key_path(store_path: &Path, payer: Address) -> PathBuf {
    executors_dir(store_path).join(format!("{payer:#x}.json"))
}

fn write_private(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    use std::io::Write;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}

/// The password every executor keystore is encrypted with, made on first use.
fn password(store_path: &Path) -> anyhow::Result<Zeroizing<String>> {
    let dir = executors_dir(store_path);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join("password");
    if !path.exists() {
        let pw = alloy_primitives::hex::encode(&*sign::random(32)?);
        write_private(&path, pw.as_bytes())?;
    }
    Ok(Zeroizing::new(
        fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?,
    ))
}

/// The address of `payer`'s executor key, if it has one.
pub fn executor_of(store_path: &Path, payer: Address) -> anyhow::Result<Option<Address>> {
    let path = key_path(store_path, payer);
    if !path.exists() {
        return Ok(None);
    }
    let v: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let a = v["address"]
        .as_str()
        .ok_or_else(|| anyhow!("{} has no address", path.display()))?;
    Ok(Some(format!("0x{}", a.trim_start_matches("0x")).parse()?))
}

/// `payer`'s executor address, making the key the first time.
fn ensure_executor(store_path: &Path, payer: Address) -> anyhow::Result<Address> {
    if let Some(a) = executor_of(store_path, payer)? {
        return Ok(a);
    }
    let (json, address) = sign::new_keystore(&password(store_path)?)?;
    write_private(&key_path(store_path, payer), &json)?;
    Ok(address)
}

fn executor_key(store_path: &Path, payer: Address) -> anyhow::Result<SigningKey> {
    sign::unlock_file(&key_path(store_path, payer), &password(store_path)?)?
        .ok_or_else(|| anyhow!("the executor password no longer opens {payer:#x}'s executor key"))
}

/// The gas budget for paying `cycles` cycles in `runs` runs (distinct due days).
fn run_gas(runs: u64, cycles: u64) -> u64 {
    runs * RUN_TX_GAS + cycles * RUN_CYCLE_GAS
}

/// Init code for `new RecurringPayer(executor, list, terms)`: the constructor's arguments are
/// `addMandates(list, terms)`'s with the executor in front, so the list moves one word down.
fn deploy_init(executor: Address, list: &[NewMandate], terms: (u8, bool)) -> Vec<u8> {
    let args = &abi::add_mandates_calldata(list, Some(terms))[4..];
    let mut out = abi::bytes(abi::RECURRING_PAYER_INIT);
    out.extend_from_slice(
        alloy_primitives::B256::left_padding_from(executor.as_slice()).as_slice(),
    );
    out.extend_from_slice(&U256::from(4 * 32).to_be_bytes::<32>());
    out.extend_from_slice(&args[32..]);
    out
}

/// CREATE's address: keccak256(rlp([sender, nonce]))[12..].
fn create_address(sender: Address, nonce: u64) -> Address {
    let mut rlp = rlp::RlpStream::new_list(2);
    rlp.append(&sender.as_slice()).append(&nonce);
    Address::from_slice(&alloy_primitives::keccak256(rlp.out())[12..])
}

/// A request's mandates and what the card shows, built by `recurring::create`.
pub struct Setup<'a> {
    pub payer: &'a Payer,
    pub mandates: &'a [Mandate],
    pub list: &'a [NewMandate],
    pub schedule: Vec<String>,
    pub lifetime: U256,
    pub payments: Vec<CardPayment>,
    /// `{approver, request, overridden}`, kept with the setup transaction for the scan.
    pub record: Value,
    pub deposit_cycles: Option<u32>,
    pub terms: (u8, bool),
    /// Each mandate's tag, decided on the card (D99).
    pub tagging: super::recurring::Tagging<'a>,
}

/// A `recurring` request with `method: "batch_payer"`: one card, one signature.
pub fn create(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    s: Setup,
    (store, history): (&mut Store, &mut storage::Writer),
) -> Outcome {
    let net = &ctx.net;
    let ch = chain(net);
    let payer = s.payer;
    // The executor pays with the 2300-gas stipend only, as BatchPayer does.
    for m in s.list {
        if !ch.code(m.payee)?.is_empty() {
            return Err(stop(
                "unsupported",
                format!(
                    "{} is a contract; the executor pays with the 2300-gas stipend only, so use method \"7702\" for it",
                    m.payee
                ),
            ));
        }
    }
    let exec = ensure_executor(&ctx.store_path, payer.address)?;
    let existing = contract_of(history, net.chain_id, payer.address)?;
    if let Some(a) = existing
        && !abi::is_recurring_payer(&ch.code(a)?, payer.address)
    {
        return Err(stop(
            "unsupported",
            format!(
                "{a}, recorded as \"{}\"'s RecurringPayer, no longer holds its code",
                payer.name
            ),
        ));
    }

    // The deposit, and the executor's gas for the cycles it covers.
    let mut deposit = U256::ZERO;
    let (mut funded, mut all) = (0u64, 0u64);
    let mut days = std::collections::BTreeSet::new();
    for m in s.mandates {
        let n = s.deposit_cycles.map_or(m.cycles, |d| d.min(m.cycles));
        deposit = deposit.saturating_add(m.amount_wei.saturating_mul(U256::from(n)));
        funded += u64::from(n);
        all += u64::from(m.cycles);
        days.extend((0..n).map(|k| m.due(k)));
    }
    let prof = State::load(&state::path_for(&ctx.store_path))?
        .profile(net.chain_id)
        .cloned()
        .unwrap_or_else(|| profile::bundled(net.chain_id));
    let mut budget_gas = run_gas(days.len() as u64, funded);
    for m in s.list {
        if !ch.exists(m.payee)? {
            budget_gas += prof.account_creation_state_gas();
        }
    }
    let fee = max_fee(&ch)?;
    let tip = cast::priority_fee(net, fee)?;
    let budget = U256::from(budget_gas).saturating_mul(fee);
    let exec_balance = ch.balance(exec)?;
    let gas_money = budget.saturating_sub(exec_balance);

    let nonce = cast::nonce(net, payer.address)?;
    let mut plan = Plan {
        payer,
        nonce,
        fee,
        tip,
        txs: Vec::new(),
    };
    let mut what = Vec::new();
    let mut gas_total = 0u64;
    let mut push = |plan: &mut Plan,
                    to: Option<Address>,
                    data: &[u8],
                    value: U256,
                    gas: u64,
                    w: String|
     -> Result<(), Stop> {
        let n = plan.nonce + plan.txs.len() as u64;
        plan.txs.push(Unsigned::Ready(cast::mktx_call(
            net,
            payer.address,
            to,
            data,
            value,
            gas,
            fee,
            tip,
            n,
        )?));
        gas_total += gas;
        what.push(w);
        Ok(())
    };
    let contract = match existing {
        None => {
            let init = deploy_init(exec, s.list, s.terms);
            let gas = with_margin(ch.estimate_create(&init, payer.address)?);
            push(
                &mut plan,
                None,
                &init,
                deposit,
                gas,
                "Deploying your RecurringPayer".into(),
            )?;
            create_address(payer.address, nonce)
        }
        Some(a) => {
            let data = abi::add_mandates_calldata(s.list, Some(s.terms));
            let gas = with_margin(ch.estimate(a, &data, deposit, payer.address)?);
            push(
                &mut plan,
                Some(a),
                &data,
                deposit,
                gas,
                format!("Adding {} recurring payment(s)", s.list.len()),
            )?;
            let onchain = ch.call(a, &abi::selector(EXECUTOR_SIG))?;
            if onchain.len() < 32 || Address::from_slice(&onchain[12..32]) != exec {
                let data =
                    abi::word_call(abi::SET_EXECUTOR_SIG, U256::from_be_slice(exec.as_slice()));
                let gas = with_margin(ch.estimate(a, &data, U256::ZERO, payer.address)?);
                push(
                    &mut plan,
                    Some(a),
                    &data,
                    U256::ZERO,
                    gas,
                    "Setting the executor".into(),
                )?;
            }
            a
        }
    };
    if gas_money > U256::ZERO {
        let gas = ch.estimate(exec, &[], gas_money, payer.address)?;
        push(
            &mut plan,
            Some(exec),
            &[],
            gas_money,
            gas,
            "Funding the executor's gas".into(),
        )?;
    }
    let max_cost = U256::from(gas_total).saturating_mul(fee);
    let out = deposit.saturating_add(gas_money);
    let balance = ch.balance(payer.address)?;
    if balance < out.saturating_add(max_cost) {
        return Err(stop(
            "preflight_failed",
            format!(
                "\"{}\" has {} ETH; this needs {} ETH now plus up to {} ETH in gas",
                payer.name,
                fmt_eth(balance),
                fmt_eth(out),
                fmt_eth(max_cost)
            ),
        ));
    }

    // The card: resolved data only.
    let mut notes = vec![format!(
        "Nothing goes to the payees now. The engine's executor key ({exec}) pays each payment below from your deposit as it falls due, without asking you again."
    )];
    notes.extend(s.schedule);
    notes.push(if funded == all {
        format!("Deposit: {} ETH now, the whole schedule.", fmt_eth(deposit))
    } else {
        format!(
            "Deposit: {} ETH now, {funded} of the {all} payments. Top it up (`fund`) or later payments are reported unpaid.",
            fmt_eth(deposit)
        )
    });
    notes.push(format!(
        "Executor gas: {} ETH now, an estimate for {} run(s) at today's fees. `mandates` warns when it runs low; `withdraw` returns what is left.",
        fmt_eth(gas_money),
        days.len()
    ));
    if s.terms.0 > 0 {
        notes.push(format!(
            "Each payment may be paid up to {} day(s) early, so nearby payments share a run.",
            s.terms.0
        ));
    }
    if s.terms.1 {
        notes.push("If several payments of one schedule are overdue at a run, only the latest is paid; the rest are skipped for good.".into());
    }
    if existing.is_none() {
        notes.push(format!(
            "First time: this deploys your RecurringPayer ({contract}), which holds the deposit. Only you can add, pause or cancel payments or withdraw; the executor can only pay what is due."
        ));
    }
    notes.push(format!(
        "{} ETH over the whole schedule. Pause or cancel any time (`mandates`).",
        fmt_eth(s.lifetime)
    ));
    let mut card = card(net, payer, balance, max_cost, notes);
    card.total_eth = fmt_eth(out);
    card.payments = s.payments;
    card.tags = s.tagging.existing.clone();
    let (raws, edits) = pay::approve_tagged(c, (re, &ctx.store_path), payer, card, |key| {
        plan.sign_all(key, net.chain_id)
    })?;

    // Recorded before anything is sent, so the scan finds the mandates whatever happens next.
    history.set_meta(
        &contract_key(net.chain_id, payer.address),
        &format!("{contract:#x}"),
    )?;
    let key = scan_key(net.chain_id, contract);
    if history.meta(&key)?.is_none() {
        let head = ch.block_number()?;
        history.set_meta(&key, &head.to_string())?;
    }
    let receipts = send_all(c, ctx, re, (history, store), payer, &raws, &what, &s.record)?;
    if !abi::is_recurring_payer(&ch.code(contract)?, payer.address) {
        return Err(stop(
            "unknown_outcome",
            format!("{contract} does not hold the expected RecurringPayer code"),
        ));
    }
    let setup = receipts
        .first()
        .map(|r| r.tx_hash.clone())
        .unwrap_or_default();
    scan(net, store, history)?;
    let rows: Vec<_> = history
        .mandates(net.chain_id, Some(&format!("{:#x}", payer.address)))?
        .into_iter()
        .filter(|m| m.created_tx_hash.as_deref() == Some(setup.as_str()))
        .collect();
    if rows.len() != s.list.len() {
        return Err(stop(
            "unknown_outcome",
            format!(
                "{setup} was mined but {} of {} mandates are logged; reconcile retries",
                rows.len(),
                s.list.len()
            ),
        ));
    }
    let tagged = super::recurring::finish_tags(history, net, payer, s.tagging, &edits, &rows)?;
    let ids: Vec<String> = rows.iter().map(|m| m.mandate_id.to_string()).collect();
    Ok((
        format!(
            "{} recurring payment(s) set up (ids {}); the executor pays them from the deposit as they fall due",
            ids.len(),
            ids.join(", ")
        ),
        json!({ "tx_hash": setup, "contract": contract, "executor": exec, "mandates": rows, "tags": tagged }),
    ))
}

// ---- The scheduler ----

/// Runs every wallet's due cycles with its executor key. Called by reconcile; a failure for
/// one wallet is reported and never stops the others or the reconcile.
pub fn tick(net: &Network, store_path: &Path, history: &mut storage::Writer) -> anyhow::Result<()> {
    for (wallet, contract) in contracts(&history.meta_like(&format!("rp:{}:", net.chain_id))?)? {
        if let Err(e) = run_wallet(net, store_path, history, wallet, contract) {
            eprintln!("recurring runs of {wallet:#x}: {e:#}");
        }
    }
    Ok(())
}

/// Logs each mined run, re-sends a stuck one at higher fees. Returns whether any is still
/// in flight (a new run then waits, so the same cycles are never sent twice at once).
fn settle_runs(
    net: &Network,
    store_path: &Path,
    history: &mut storage::Writer,
    wallet: Address,
) -> anyhow::Result<bool> {
    let key = run_key(net.chain_id, wallet);
    let Some(v) = history.meta(&key)? else {
        return Ok(false);
    };
    let mut runs: Vec<Value> = serde_json::from_str(&v)?;
    let exec = executor_of(store_path, wallet)?;
    let mined = match exec {
        Some(e) => cast::mined_nonce(net, e)?,
        None => u64::MAX,
    };
    let at = store::now();
    let wallet_hex = format!("{wallet:#x}");
    let mut left = Vec::new();
    for mut r in runs.drain(..) {
        let hashes: Vec<String> = r["hashes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|h| h.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(rc) = hashes
            .iter()
            .find_map(|h| cast::wait_receipt(net, h, 1).ok())
        {
            history.payer_event(
                (net.chain_id, &wallet_hex),
                0,
                "run",
                &rc.tx_hash,
                Some(gas_cost(&rc)),
                None,
                at,
            )?;
            continue;
        }
        let raw = r["raw"].as_str().unwrap_or_default().to_string();
        let p = sign::priced(&raw)?;
        if mined > p.nonce {
            // Its nonce went to another transaction: nothing more to wait for.
            continue;
        }
        if at.saturating_sub(r["at"].as_u64().unwrap_or(at)) >= STUCK_SECS {
            let fee = max_fee(&chain(net))?.max(p.max_fee * U256::from(5u64) / U256::from(4u64));
            let tip = cast::priority_fee(net, fee)?
                .max(p.tip * U256::from(5u64) / U256::from(4u64))
                .min(fee);
            let signed = sign::sign(
                &executor_key(store_path, wallet)?,
                &sign::repriced(&raw, tip, fee)?,
            )?;
            let hash = cast::raw_tx_hash(&signed)?;
            if let Err(e) = cast::publish(net, &signed) {
                eprintln!("re-sending run {hash}: {e:#}");
            }
            if let Some(a) = r["hashes"].as_array_mut() {
                a.push(json!(hash));
            }
            r["raw"] = json!(signed);
            r["at"] = json!(at);
        }
        left.push(r);
    }
    if left.is_empty() {
        history.drop_meta(&key)?;
        Ok(false)
    } else {
        history.set_meta(&key, &Value::Array(left).to_string())?;
        Ok(true)
    }
}

fn run_wallet(
    net: &Network,
    store_path: &Path,
    history: &mut storage::Writer,
    wallet: Address,
    contract: Address,
) -> anyhow::Result<()> {
    if settle_runs(net, store_path, history, wallet)? {
        return Ok(());
    }
    let ch = chain(net);
    let contract_hex = format!("{contract:#x}");
    let live: Vec<storage::MandateRow> = history
        .mandates(net.chain_id, Some(&format!("{wallet:#x}")))?
        .into_iter()
        .filter(|m| {
            m.status == "active" && m.contract_address.as_deref() == Some(contract_hex.as_str())
        })
        .collect();
    if live.is_empty() {
        return Ok(());
    }
    // What is due, in id order, and whether the deposit covers each mandate's first cycle.
    let mut left = ch.balance(contract)?;
    let deposit = left;
    let (mut ids, mut short) = (Vec::new(), Vec::new());
    for m in &live {
        let d = ch.call(
            contract,
            &abi::mandate_call(abi::DUE_NOW_SIG, m.mandate_id, None),
        )?;
        let (cycles, total) = (small(word(&d, 0)), word(&d, 1));
        if cycles == 0 {
            continue;
        }
        let one = total / U256::from(cycles);
        if left >= one {
            ids.push(m.mandate_id);
            left = left.saturating_sub(total);
        } else {
            short.push(m.mandate_id);
        }
    }
    // A short deposit is sent once a day (the contract then logs it unpaid), not each tick.
    let mark = format!("{}:{deposit}", mandate::today());
    let skey = short_key(net.chain_id, wallet);
    if !short.is_empty() && history.meta(&skey)?.as_deref() != Some(mark.as_str()) {
        ids.extend(&short);
        history.set_meta(&skey, &mark)?;
    }
    if ids.is_empty() {
        return Ok(());
    }
    let key = executor_key(store_path, wallet)?;
    let exec = sign::address_of(&key);
    let prof = State::load(&state::path_for(store_path))?
        .profile(net.chain_id)
        .cloned()
        .unwrap_or_else(|| profile::bundled(net.chain_id));
    let limit = plan::limits(&prof, DEFAULT_BLOCK_SHARE_PCT).regular;
    let mut chunks = Vec::new();
    split(&ch, contract, exec, &ids, limit, &mut chunks)?;
    let fee = max_fee(&ch)?;
    let tip = cast::priority_fee(net, fee)?;
    let need = U256::from(chunks.iter().map(|(_, g)| g).sum::<u64>()).saturating_mul(fee);
    let have = ch.balance(exec)?;
    if have < need {
        anyhow::bail!(
            "the executor {exec} has {} ETH and this run can cost {} ETH; top it up with `fund`",
            fmt_eth(have),
            fmt_eth(need)
        );
    }
    let nonce = cast::nonce(net, exec)?;
    let mut runs = Vec::new();
    for (i, (chunk, gas)) in chunks.iter().enumerate() {
        let unsigned = cast::mktx_call(
            net,
            exec,
            Some(contract),
            &abi::run_due_calldata(chunk),
            U256::ZERO,
            *gas,
            fee,
            tip,
            nonce + i as u64,
        )?;
        let signed = sign::sign(&key, &unsigned)?;
        let hash = cast::raw_tx_hash(&signed)?;
        // Recorded before it is sent, like a payment (D83).
        runs.push(json!({ "hashes": [hash], "raw": signed, "at": store::now() }));
        history.set_meta(
            &run_key(net.chain_id, wallet),
            &Value::Array(runs.clone()).to_string(),
        )?;
        cast::publish(net, &signed)?;
    }
    drop(key);
    if let Some(last) = runs.last().and_then(|r| r["hashes"][0].as_str()) {
        let _ = cast::wait_receipt(net, last, RECEIPT_TRIES);
    }
    settle_runs(net, store_path, history, wallet)?;
    Ok(())
}

/// Splits `ids` into runs whose estimated gas fits `limit`, halving as needed.
fn split(
    ch: &crate::batch::chain::Chain,
    contract: Address,
    exec: Address,
    ids: &[u64],
    limit: u64,
    out: &mut Vec<(Vec<u64>, u64)>,
) -> anyhow::Result<()> {
    let gas = with_margin(ch.estimate(contract, &abi::run_due_calldata(ids), U256::ZERO, exec)?);
    if gas <= limit || ids.len() == 1 {
        out.push((ids.to_vec(), gas));
        return Ok(());
    }
    let (a, b) = ids.split_at(ids.len() / 2);
    split(ch, contract, exec, a, limit, out)?;
    split(ch, contract, exec, b, limit, out)
}

// ---- Deposit and executor management ----

/// A change to a wallet's RecurringPayer the payer signs on a card.
pub enum Op {
    /// Adds to the deposit and/or the executor's gas.
    Fund { deposit: U256, gas: U256 },
    /// Takes back `amount` of the deposit (all of it when `None`); with `sweep_gas`, the
    /// executor also sends what gas money it has left back to the wallet.
    Withdraw {
        amount: Option<U256>,
        sweep_gas: bool,
    },
    /// Replaces the executor key with a new one; the old one's gas moves to the new one.
    Rotate,
}

pub fn manage(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    store: &mut Store,
    payer_name: &str,
    op: Op,
) -> Outcome {
    let net = &ctx.net;
    let ch = chain(net);
    let payer = store.data.payer(payer_name).cloned().ok_or_else(|| {
        stop(
            "unknown_payer",
            format!("no wallet called \"{payer_name}\""),
        )
    })?;
    let mut history = storage::Writer::open(&ctx.db_path)?;
    let contract = contract_of(&history, net.chain_id, payer.address)?.ok_or_else(|| {
        stop(
            "not_found",
            format!(
                "\"{}\" has no recurring payments paid from a deposit",
                payer.name
            ),
        )
    })?;
    let exec = ensure_executor(&ctx.store_path, payer.address)?;
    if settle_runs(net, &ctx.store_path, &mut history, payer.address)? {
        return Err(stop(
            "busy",
            "an executor run is still being mined; try again in a few minutes",
        ));
    }
    let fee = max_fee(&ch)?;
    let tip = cast::priority_fee(net, fee)?;
    let nonce = cast::nonce(net, payer.address)?;
    let held = ch.balance(contract)?;
    let exec_balance = ch.balance(exec)?;
    let mut txs = Vec::new();
    let mut what = Vec::new();
    let mut notes = Vec::new();
    let mut gas_total = 0u64;
    let mut out = U256::ZERO;
    let mut add = |to: Address, data: Vec<u8>, value: U256, w: String| -> Result<(), Stop> {
        let gas = with_margin(ch.estimate(to, &data, value, payer.address)?);
        txs.push(Unsigned::Ready(cast::mktx_call(
            net,
            payer.address,
            Some(to),
            &data,
            value,
            gas,
            fee,
            tip,
            nonce + txs.len() as u64,
        )?));
        gas_total += gas;
        what.push(w);
        Ok(())
    };
    let mut rotate_to = None;
    let mut sweep_back = false;
    match op {
        Op::Fund { deposit, gas } => {
            if deposit.is_zero() && gas.is_zero() {
                return Err(stop("bad_request", "nothing to add"));
            }
            if !deposit.is_zero() {
                add(
                    contract,
                    Vec::new(),
                    deposit,
                    "Topping up the deposit".into(),
                )?;
                notes.push(format!(
                    "Add {} ETH to the deposit in {contract} (now {} ETH).",
                    fmt_eth(deposit),
                    fmt_eth(held)
                ));
            }
            if !gas.is_zero() {
                add(exec, Vec::new(), gas, "Funding the executor's gas".into())?;
                notes.push(format!(
                    "Send {} ETH to the executor {exec} for gas (now {} ETH).",
                    fmt_eth(gas),
                    fmt_eth(exec_balance)
                ));
            }
            out = deposit.saturating_add(gas);
        }
        Op::Withdraw { amount, sweep_gas } => {
            let amount = amount.unwrap_or(held);
            if amount > held {
                return Err(stop(
                    "bad_request",
                    format!("the deposit holds {} ETH", fmt_eth(held)),
                ));
            }
            if !amount.is_zero() {
                add(
                    contract,
                    abi::word_call(abi::WITHDRAW_SIG, amount),
                    U256::ZERO,
                    "Withdrawing from the deposit".into(),
                )?;
                notes.push(format!(
                    "Take {} ETH of the {} ETH deposit back to this wallet. Payments it no longer covers are reported unpaid when they fall due.",
                    fmt_eth(amount),
                    fmt_eth(held)
                ));
            }
            if sweep_gas {
                sweep_back = true;
                notes.push(format!(
                    "Then the executor {exec} sends back what is left of its {} ETH gas money (no runs until you `fund` it again).",
                    fmt_eth(exec_balance)
                ));
            } else if amount.is_zero() {
                return Err(stop("bad_request", "nothing to withdraw"));
            }
        }
        Op::Rotate => {
            let (json, new) = sign::new_keystore(&password(&ctx.store_path)?)?;
            add(
                contract,
                abi::word_call(abi::SET_EXECUTOR_SIG, U256::from_be_slice(new.as_slice())),
                U256::ZERO,
                "Replacing the executor".into(),
            )?;
            notes.push(format!(
                "Replace the executor key {exec} with a new one, {new}. The old one can no longer run payments, and its {} ETH gas money moves to the new one.",
                fmt_eth(exec_balance)
            ));
            rotate_to = Some((json, new));
        }
    }
    let max_cost = U256::from(gas_total).saturating_mul(fee);
    let balance = ch.balance(payer.address)?;
    let mut card = card(net, &payer, balance, max_cost, notes);
    card.total_eth = fmt_eth(out);
    let plan = Plan {
        payer: &payer,
        nonce,
        fee,
        tip,
        txs,
    };
    let raws = if plan.txs.is_empty() {
        pay::approve_with_key(c, (re, &ctx.store_path), &payer, card, |_| Ok(Vec::new()))?
    } else {
        pay::approve_with_key(c, (re, &ctx.store_path), &payer, card, |key| {
            plan.sign_all(key, net.chain_id)
        })?
    };
    let record = json!({ "approver": c.peer });
    let receipts = send_all(
        c,
        ctx,
        re,
        (&mut history, store),
        &payer,
        &raws,
        &what,
        &record,
    )?;
    let mut msg = receipts
        .iter()
        .map(|r| r.tx_hash.clone())
        .collect::<Vec<_>>()
        .join(", ");
    match (sweep_back, rotate_to) {
        (_, Some((json, new))) => {
            // The new key goes in place only once the contract names it; the old one is kept.
            let path = key_path(&ctx.store_path, payer.address);
            let old = executors_dir(&ctx.store_path)
                .join(format!("{:#x}.retired-{exec:#x}.json", payer.address));
            let old_key = executor_key(&ctx.store_path, payer.address)?;
            fs::rename(&path, &old).map_err(anyhow::Error::from)?;
            write_private(&path, &json)?;
            if let Some(h) = sweep(net, &old_key, new)? {
                msg = format!("{msg}; old executor's gas moved in {h}");
            }
        }
        (true, None) => {
            let key = executor_key(&ctx.store_path, payer.address)?;
            if let Some(h) = sweep(net, &key, payer.address)? {
                msg = format!("{msg}; executor gas returned in {h}");
            }
        }
        _ => {}
    }
    scan(net, store, &mut history)?;
    Ok((
        format!("done ({msg})"),
        json!({ "contract": contract, "executor": executor_of(&ctx.store_path, payer.address)? }),
    ))
}

/// Sends everything `key`'s account holds, less the transfer's gas, to `to`. `None` when
/// there is less than the gas.
fn sweep(net: &Network, key: &SigningKey, to: Address) -> anyhow::Result<Option<String>> {
    let ch = chain(net);
    let from = sign::address_of(key);
    let fee = max_fee(&ch)?;
    let gas = ch.estimate(to, &[], U256::from(1u64), from)?;
    let cost = U256::from(gas).saturating_mul(fee);
    let have = ch.balance(from)?;
    if have <= cost {
        return Ok(None);
    }
    let unsigned = cast::mktx_call(
        net,
        from,
        Some(to),
        &[],
        have - cost,
        gas,
        fee,
        fee,
        cast::nonce(net, from)?,
    )?;
    let signed = sign::sign(key, &unsigned)?;
    let hash = cast::publish(net, &signed)?;
    cast::wait_receipt(net, &hash, RECEIPT_TRIES)?;
    Ok(Some(hash))
}

/// The per-wallet part of `Query::Mandates`: deposit, executor gas and warnings.
pub fn wallets(ctx: &Ctx, rows: &[storage::MandateRow]) -> anyhow::Result<Vec<Value>> {
    let ch = chain(&ctx.net);
    let r = storage::Reader::open(&ctx.db_path)?;
    let mut out = Vec::new();
    for (wallet, contract) in contracts(&r.meta_like(&format!("rp:{}:", ctx.net.chain_id))?)? {
        let contract_hex = format!("{contract:#x}");
        let mine: Vec<_> = rows
            .iter()
            .filter(|m| {
                m.contract_address.as_deref() == Some(contract_hex.as_str()) && m.status == "active"
            })
            .collect();
        let (mut owed, mut cycles, mut days) =
            (U256::ZERO, 0u64, std::collections::BTreeSet::new());
        for m in &mine {
            let d = ch.call(
                contract,
                &abi::mandate_call("mandate(uint256)", m.mandate_id, None),
            )?;
            let paid = small(word(&d, 6)) as u32;
            let amount = U256::from_str_radix(&m.amount_atomic, 10).unwrap_or_default();
            let n = m.count.saturating_sub(paid);
            owed = owed.saturating_add(amount.saturating_mul(U256::from(n)));
            cycles += u64::from(n);
            days.extend((paid..m.count).map(|k| m.due_day(k)));
        }
        let deposit = ch.balance(contract)?;
        let exec = executor_of(&ctx.store_path, wallet)?;
        let gas_held = exec.map(|e| ch.balance(e)).transpose()?.unwrap_or_default();
        let gas_needed =
            U256::from(run_gas(days.len() as u64, cycles)).saturating_mul(max_fee(&ch)?);
        let mut warnings = Vec::new();
        if deposit < owed {
            warnings.push(format!(
                "the deposit holds {} ETH of the {} ETH still to pay; `fund` it or later payments are reported unpaid",
                fmt_eth(deposit),
                fmt_eth(owed)
            ));
        }
        if gas_held < gas_needed {
            warnings.push(format!(
                "the executor has {} ETH of gas money, about {} ETH at today's fees for the {} run(s) left; `fund` it",
                fmt_eth(gas_held),
                fmt_eth(gas_needed),
                days.len()
            ));
        }
        out.push(json!({
            "payer_address": format!("{wallet:#x}"),
            "contract": contract_hex,
            "deposit_eth": fmt_eth(deposit),
            "owed_eth": fmt_eth(owed),
            "executor": exec,
            "executor_gas_eth": fmt_eth(gas_held),
            "warnings": warnings,
        }));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_deploy_moves_the_list_one_word_down() {
        let list = [NewMandate {
            payee: Address::repeat_byte(0x11),
            amount: U256::from(5u64),
            cap: U256::from(5u64),
            start: 20_000,
            every: 7,
            count: 4,
        }];
        let exec = Address::repeat_byte(0xee);
        let init = deploy_init(exec, &list, (3, true));
        let args = &init[abi::bytes(abi::RECURRING_PAYER_INIT).len()..];
        let w = |i: usize| U256::from_be_slice(&args[i * 32..i * 32 + 32]);
        assert_eq!(&args[12..32], exec.as_slice());
        assert_eq!(w(1), U256::from(128u64));
        assert_eq!(
            (w(2), w(3), w(4)),
            (U256::from(3u64), U256::from(1u64), U256::from(1u64))
        );
        assert_eq!(args.len(), 32 * (5 + 9));
    }

    #[test]
    fn the_run_budget_counts_runs_and_cycles() {
        assert_eq!(run_gas(1, 1), 81_000);
        assert_eq!(run_gas(2, 3), 42_000 + 180_000);
    }
}
