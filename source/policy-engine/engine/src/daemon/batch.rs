//! f03_engine_refactor. Several payees in one request on the daemon (D81): the saved
//! batching mode (A, B, B.1, B.2; D46) decides what fails together, the decider
//! (`multi::plan`) decides which payments share one `payChunk` call to the payer's
//! BatchPayer, and the rest go as plain transfers. The first batch from a wallet deploys its
//! BatchPayer, on its own card. EIP-7702 is not signed here.

use alloy_primitives::{Address, U256};
use engine_proto::{Card, ModeEstimate, ModeOption};

use crate::batch::abi;
use crate::batch::chain::{Chain, Keys};
use crate::batch::run::{facts, max_fee};
use crate::batch::state::{self, Setup, SetupKind, State};
use crate::input::fmt_eth;
use crate::multi::flow::{chunk_id, plain_costs};
use crate::multi::plan::{Costs, Fact, Single, decide};
use crate::multi::settings::{self, Method, Mode, Settings};
use crate::store::{Payer, Store};
use crate::types::{Preflight, Receipt, ResolvedTx};
use crate::{cast, storage};

use super::Ctx;
use super::conn::{Conn, Stop, stop};
use super::pay::{RECEIPT_TRIES, approve_and_sign};

/// Most gas one transaction may use (EIP-7825).
const TX_GAS_CAP: u64 = 1 << 24;

/// One transaction to sign: a plain transfer (one payment) or a `payChunk` (several).
pub struct Out {
    /// Indices of the payments it carries.
    pub items: Vec<usize>,
    pub to: Address,
    pub data: Vec<u8>,
    pub value: U256,
    pub gas: u64,
}

/// What a request with more than one payee will send. One payee is always one transfer.
pub struct Plan {
    pub mode: Mode,
    /// The payments batched together, in request order. At most one chunk: up to 100
    /// payees fit one transaction (D50).
    pub chunk: Vec<usize>,
    pub singles: Vec<(usize, Single)>,
    /// The payer's BatchPayer, once deployed.
    pub target: Option<Address>,
}

/// The mode picked for these payments (`ask_mode`) applied to them. Reads the chain (which
/// payees have code) and the payer's BatchPayer, but sends nothing.
pub fn plan(ctx: &Ctx, payer: &Payer, txs: &[ResolvedTx], mode: Mode) -> Result<Plan, Stop> {
    let c = Chain {
        net: &ctx.net,
        keys: Keys::User,
    };
    let payees: Vec<_> = txs.iter().map(|t| (t.payee_address, None)).collect();
    let fs: Vec<Fact> = facts(&c, &payees)?
        .into_iter()
        .map(|f| Fact {
            has_code: f.has_code,
            creates_account: !f.exists,
        })
        .collect();
    // ponytail: no gas profile, so no chunk splitting and no "mode A is cheaper" note; both
    // matter only past one transaction's limits, which 100 payees don't reach (D50).
    let (costs, lim) = plain_costs();
    let d = decide(mode, &fs, &costs, &lim).map_err(|_| stop("bad_request", "too many payees"))?;
    let chunk = d.chunks.into_iter().next().unwrap_or_default();
    let mut target = None;
    if !chunk.is_empty() {
        let s = Settings::load(&settings::path_for(&ctx.store_path))?;
        if s.method(&payer.name) == Some(Method::Delegated) {
            return Err(stop(
                "unsupported",
                format!(
                    "\"{}\" batches with EIP-7702, which the daemon can't sign; use `batch mode A`",
                    payer.name
                ),
            ));
        }
        target = batch_payer(&c, &ctx.store_path, payer.address)?;
    }
    Ok(Plan {
        mode,
        chunk,
        singles: d.singles,
        target,
    })
}

/// Asks which batching mode these payments go in (D123), the saved one marked, each option
/// with what it would cost them (`estimates`, D133).
pub fn ask_mode(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    store: &mut Store,
    estimates: Vec<Option<ModeEstimate>>,
) -> Result<Mode, Stop> {
    let path = settings::path_for(&ctx.store_path);
    let options = Mode::ALL
        .iter()
        .zip(estimates.into_iter().chain(std::iter::repeat(None)))
        .map(|(m, estimate)| ModeOption {
            code: m.code().into(),
            label: m.label().into(),
            example: m.example().into(),
            estimate,
        })
        .collect();
    let saved = Settings::load(&path)?.mode.map(|m| m.code().to_string());
    let code = super::choose_mode(
        c,
        re,
        store,
        ("How to send these payments", options),
        saved,
        |code| {
            let mut s = Settings::load(&path)?;
            s.mode = Mode::ALL.into_iter().find(|m| m.code() == code);
            s.save(&path)
        },
    )?;
    Ok(Mode::ALL
        .into_iter()
        .find(|m| m.code() == code)
        .expect("one of the options"))
}

/// The payer's BatchPayer if it is deployed with today's code and owned by the payer.
fn batch_payer(
    c: &Chain,
    store_path: &std::path::Path,
    payer: Address,
) -> anyhow::Result<Option<Address>> {
    let st = State::load(&state::path_for(store_path))?;
    let Some(s) = st
        .setup(c.net.chain_id, payer)
        .filter(|s| s.kind == SetupKind::BatchPayer)
    else {
        return Ok(None);
    };
    Ok(abi::is_current_batch_payer(&c.code(s.contract)?, payer).then_some(s.contract))
}

/// The transactions to sign: the chunk first (estimated live against the BatchPayer), then
/// each single with its preflight estimate.
pub fn outs(
    ctx: &Ctx,
    plan: &Plan,
    run: &str,
    payer: &Payer,
    txs: &[ResolvedTx],
    pres: &[Preflight],
) -> Result<Vec<Out>, Stop> {
    let mut outs = Vec::new();
    if let Some(target) = plan.target.filter(|_| !plan.chunk.is_empty()) {
        let list: Vec<(Address, U256)> = plan
            .chunk
            .iter()
            .map(|&i| (txs[i].payee_address, txs[i].amount_wei))
            .collect();
        let value = list
            .iter()
            .fold(U256::ZERO, |a, (_, v)| a.saturating_add(*v));
        let atomic = plan.mode != Mode::PerPayment;
        let data = abi::pay_chunk_calldata(chunk_id(run, "C1"), &list, atomic);
        let c = Chain {
            net: &ctx.net,
            keys: Keys::User,
        };
        let est = c
            .estimate(target, &data, value, payer.address)
            .map_err(|e| stop("preflight_failed", format!("{e:#}")))?;
        let gas = chunk_gas(est, atomic);
        if gas > TX_GAS_CAP {
            return Err(stop(
                "bad_request",
                format!("the batch needs {gas} gas, over one transaction's limit"),
            ));
        }
        outs.push(Out {
            items: plan.chunk.clone(),
            to: target,
            data,
            value,
            gas,
        });
    }
    for (i, _) in &plan.singles {
        outs.push(Out {
            items: vec![*i],
            to: txs[*i].payee_address,
            data: Vec::new(),
            value: txs[*i].amount_wei,
            gas: pres[*i].gas_units,
        });
    }
    Ok(outs)
}

/// The gas a `payChunk` signs with, from its success-path estimate. B.2 (`atomic` false) logs
/// and refunds a failed payment, which that estimate leaves out (D49): without headroom one
/// failure could revert everyone.
pub fn chunk_gas(est: u64, atomic: bool) -> u64 {
    if atomic { est } else { est + est / 10 + 15_000 }
}

/// What each mode in `Mode::ALL` would cost these payments, for the mode prompt (D133).
/// Each mode is split the way `plan` will split it; a separate payment costs its preflight
/// estimate and the batch its live `payChunk` estimate against the payer's BatchPayer. With
/// no BatchPayer yet, the deploy is estimated live and the batch from the saved gas profile
/// (`live` false), or left out when there is none. A mode that can't be estimated (EIP-7702
/// batching, a failed RPC call) gets `None`: the prompt still shows it.
pub fn estimates(
    ctx: &Ctx,
    payer: &Payer,
    txs: &[ResolvedTx],
    pres: &[Preflight],
) -> Vec<Option<ModeEstimate>> {
    let c = Chain {
        net: &ctx.net,
        keys: Keys::User,
    };
    let payees: Vec<_> = txs.iter().map(|t| (t.payee_address, None)).collect();
    let Ok(found) = facts(&c, &payees) else {
        return vec![None; Mode::ALL.len()];
    };
    let fs: Vec<Fact> = found
        .into_iter()
        .map(|f| Fact {
            has_code: f.has_code,
            creates_account: !f.exists,
        })
        .collect();
    let delegated = Settings::load(&settings::path_for(&ctx.store_path))
        .ok()
        .and_then(|s| s.method(&payer.name))
        == Some(Method::Delegated);
    let target = batch_payer(&c, &ctx.store_path, payer.address)
        .ok()
        .flatten();
    let profile = State::load(&state::path_for(&ctx.store_path))
        .ok()
        .and_then(|st| st.profile(ctx.net.chain_id).cloned());
    let setup = if target.is_none() {
        c.estimate_create(&abi::bytes(abi::BATCH_PAYER_INIT), payer.address)
            .ok()
    } else {
        None
    };
    let fee = pres.first().map_or(U256::ZERO, |p| p.gas_price_wei);
    // Live batch estimates, one per kind of chunk (B and B.1 share one).
    let mut live: [Option<Option<u64>>; 2] = [None, None];
    let (costs, lim) = plain_costs();
    Mode::ALL
        .iter()
        .map(|&mode| {
            let d = decide(mode, &fs, &costs, &lim).ok()?;
            let singles: u64 = d.singles.iter().map(|(i, _)| pres[*i].gas_units).sum();
            let Some(chunk) = d.chunks.first().filter(|ch| !ch.is_empty()) else {
                return Some(estimate(d.singles.len(), Some(singles), None, true, fee));
            };
            if delegated {
                return None;
            }
            let atomic = mode != Mode::PerPayment;
            let n = d.singles.len() + 1;
            match target {
                Some(t) => {
                    let est = *live[usize::from(atomic)].get_or_insert_with(|| {
                        let list: Vec<(Address, U256)> = chunk
                            .iter()
                            .map(|&i| (txs[i].payee_address, txs[i].amount_wei))
                            .collect();
                        let value = list
                            .iter()
                            .fold(U256::ZERO, |a, (_, v)| a.saturating_add(*v));
                        let data =
                            abi::pay_chunk_calldata(chunk_id("estimate", "C1"), &list, atomic);
                        c.estimate(t, &data, value, payer.address).ok()
                    });
                    let gas = chunk_gas(est?, atomic);
                    Some(estimate(n, Some(singles + gas), None, true, fee))
                }
                None => {
                    let batch = profile.as_ref().map(|p| {
                        let pc = Costs::from_profile(p, Method::Contract, false);
                        let raw = chunk.iter().fold(pc.fixed, |a, &i| {
                            a + if fs[i].creates_account {
                                pc.per_new
                            } else {
                                pc.per_existing
                            }
                        });
                        chunk_gas(raw, atomic)
                    });
                    let gas = batch.zip(setup).map(|(b, s)| singles + b + s);
                    Some(estimate(n + 1, gas, setup, false, fee))
                }
            }
        })
        .collect()
}

fn estimate(
    transactions: usize,
    gas: Option<u64>,
    setup_gas: Option<u64>,
    live: bool,
    max_fee: U256,
) -> ModeEstimate {
    ModeEstimate {
        transactions: transactions as u32,
        gas,
        max_fee_eth: gas.map(|g| fmt_eth(U256::from(g).saturating_mul(max_fee))),
        setup_gas,
        live,
    }
}

/// The card's lines on how the payments go out: the mode in force with its worked example,
/// then the batch and each separate payment.
pub fn notes(plan: &Plan, txs: &[ResolvedTx]) -> Vec<String> {
    let name = |i: usize| {
        txs[i]
            .payee_name
            .clone()
            .unwrap_or_else(|| txs[i].payee_address.to_string())
    };
    let mut lines = vec![
        format!("Mode {} (change with `batch mode`)", plan.mode.label()),
        plan.mode.example().to_string(),
    ];
    if !plan.chunk.is_empty() {
        let who: Vec<String> = plan.chunk.iter().map(|&i| name(i)).collect();
        lines.push(format!("One transaction: {}", who.join(", ")));
    }
    for (i, why) in &plan.singles {
        lines.push(format!("Separate: {} ({})", name(*i), why.reason()));
    }
    lines
}

/// Deploys the payer's BatchPayer on its own card, approved with the keystore password,
/// and records it. Only this wallet can call it.
pub fn deploy(c: &mut Conn, ctx: &Ctx, re: &str, payer: &Payer) -> Result<Address, Stop> {
    let net = &ctx.net;
    let ch = Chain {
        net,
        keys: Keys::User,
    };
    let init = abi::bytes(abi::BATCH_PAYER_INIT);
    let gas = ch.estimate_create(&init, payer.address)?;
    let fee = max_fee(&ch)?;
    let tip = cast::priority_fee(net, fee)?;
    let nonce = cast::nonce(net, payer.address)?;
    let balance = ch.balance(payer.address)?;
    let cost = U256::from(gas).saturating_mul(fee);
    if balance < cost {
        return Err(stop(
            "preflight_failed",
            format!(
                "deploying the BatchPayer can cost {} ETH; \"{}\" has {} ETH",
                fmt_eth(cost),
                payer.name,
                fmt_eth(balance)
            ),
        ));
    }
    let unsigned = cast::mktx_call(
        net,
        payer.address,
        None,
        &init,
        U256::ZERO,
        gas,
        fee,
        tip,
        nonce,
    )?;
    let card = Card {
        network: net.name.into(),
        chain_id: net.chain_id,
        payer_name: payer.name.clone(),
        payer_address: payer.address.to_string(),
        balance_eth: fmt_eth(balance),
        payments: Vec::new(),
        total_eth: "0".into(),
        max_fee_eth: fmt_eth(cost),
        tags: Vec::new(),
        files: Vec::new(),
        notes: vec![
            "One-time setup: deploy your BatchPayer contract, so payments to several payees can go in one transaction.".into(),
            "Only this wallet can call it. No payment is sent with this card; the payments' card comes next.".into(),
        ],
        tokens: Vec::new(),
        simulation: Vec::new(),
        signer: None,
        speed: None,
    };
    let signed = approve_and_sign(c, (re, &ctx.store_path), payer, card, &[unsigned])?;
    let mut history = storage::Writer::open(&ctx.db_path)?;
    let hash = super::publish(net, &mut history, &signed[0], None, "batch_payer_deploy")?;
    let receipt = cast::wait_receipt(net, &hash, RECEIPT_TRIES).map_err(|e| {
        stop(
            "unknown_outcome",
            format!("the BatchPayer deploy {hash} has no receipt yet ({e:#}); try again later"),
        )
    })?;
    history.save_receipt(net.chain_id, &receipt);
    if !receipt.success {
        return Err(stop(
            "not_sent",
            format!("the BatchPayer deploy {hash} reverted"),
        ));
    }
    // CREATE's address: keccak256(rlp([sender, nonce]))[12..], from what was signed.
    let mut rlp = rlp::RlpStream::new_list(2);
    rlp.append(&payer.address.as_slice()).append(&nonce);
    let contract = Address::from_slice(&alloy_primitives::keccak256(rlp.out())[12..]);
    let code = ch.code(contract)?;
    if !abi::is_current_batch_payer(&code, payer.address) {
        return Err(stop(
            "not_sent",
            format!("{contract} does not hold the expected BatchPayer code"),
        ));
    }
    let path = state::path_for(&ctx.store_path);
    let mut st = State::load(&path)?;
    st.set_setup(Setup {
        chain_id: net.chain_id,
        payer: payer.address,
        kind: SetupKind::BatchPayer,
        contract,
        code_hash: alloy_primitives::keccak256(&code),
        tx_hash: hash,
    });
    st.save(&path)?;
    eprintln!("request {re}: BatchPayer for {} at {contract}", payer.name);
    Ok(contract)
}

/// What a mined transaction did to each payment it carried, by payee: `Some(true)` paid,
/// `Some(false)` not paid, `None` unknown. A batch is read from the logs its BatchPayer
/// emitted under the run's chunk id; logs that don't add up leave every payment unknown,
/// never paid (D49).
pub fn outcomes(
    ctx_net: &crate::types::Network,
    store_path: &std::path::Path,
    receipt: &Receipt,
    payer: Address,
    run: &str,
    payees: &[Address],
) -> Vec<Option<bool>> {
    if payees.len() == 1 || !receipt.success {
        return vec![Some(receipt.success); payees.len()];
    }
    let c = Chain {
        net: ctx_net,
        keys: Keys::User,
    };
    let read = || -> anyhow::Result<Option<abi::ChunkOutcome>> {
        let emitter = State::load(&state::path_for(store_path))?
            .setup(ctx_net.chain_id, payer)
            .map(|s| s.contract);
        let logs = c.receipt_with_logs(&receipt.tx_hash)?.map(|(_, l)| l);
        Ok(emitter
            .zip(logs)
            .and_then(|(e, l)| abi::chunk_outcome(&l, e, chunk_id(run, "C1"))))
    };
    match read() {
        Ok(Some(o)) => payees
            .iter()
            .map(|p| Some(!o.failed_payees.contains(p)))
            .collect(),
        Ok(None) => vec![None; payees.len()],
        Err(e) => {
            eprintln!("{}: reading the batch's logs: {e:#}", receipt.tx_hash);
            vec![None; payees.len()]
        }
    }
}

/// Settles one payment from its transaction's receipt. A batch's gas is split evenly over
/// its payments, so the history's gas totals add up to what was paid. `signed` is the gas
/// limit and max fee the transaction was signed with, when known.
pub fn settle(
    history: &mut storage::Writer,
    store: &mut crate::store::Store,
    (row, entry): (&str, Option<u64>),
    receipt: &Receipt,
    (paid, share): (bool, u64),
    signed: Option<(u64, U256)>,
) -> anyhow::Result<()> {
    let r = Receipt {
        success: paid,
        gas_used: receipt.gas_used / share.max(1),
        ..receipt.clone()
    };
    if let Err(e) = history.settle(row, &r, signed.map(|s| s.0), signed.map(|s| s.1)) {
        eprintln!("{}: history row {row}: {e:#}", receipt.tx_hash);
    }
    match entry {
        Some(id) => store.settle(id, &r),
        None => Ok(()),
    }
}

/// Settles one payment that a mined cancel kept from going out (D83): history `dropped`,
/// ledger not counting, the cancel's gas split like a batch's.
pub fn settle_cancelled(
    history: &mut storage::Writer,
    store: &mut crate::store::Store,
    (row, entry): (&str, Option<u64>),
    receipt: &Receipt,
    share: u64,
    signed: Option<(u64, U256)>,
) -> anyhow::Result<()> {
    let r = Receipt {
        success: false,
        gas_used: receipt.gas_used / share.max(1),
        ..receipt.clone()
    };
    if let Err(e) = history.settle_cancelled(row, &r, signed.map(|s| s.0), signed.map(|s| s.1)) {
        eprintln!("{}: history row {row}: {e:#}", receipt.tx_hash);
    }
    match entry {
        Some(id) => store.settle(id, &r),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_says_how_payments_go_out() {
        let mut txs = vec![
            crate::policy::tests::tx(1, 1, None, None),
            crate::policy::tests::tx(1, 1, None, None),
            crate::policy::tests::tx(1, 1, None, None),
        ];
        txs[1].payee_name = Some("bob".into());
        txs[2].payee_name = None;
        txs[2].payee_address = Address::repeat_byte(0xc0);
        let plan = Plan {
            mode: Mode::PerPayment,
            chunk: vec![0, 1],
            singles: vec![(2, Single::HasCode)],
            target: None,
        };
        assert_eq!(
            notes(&plan, &txs),
            [
                "Mode B.2: batched in chunks, each payment on its own (change with `batch mode`)"
                    .to_string(),
                Mode::PerPayment.example().into(),
                "One transaction: alice, bob".into(),
                format!(
                    "Separate: {} (payee has code: always sent on its own)",
                    Address::repeat_byte(0xc0)
                ),
            ]
        );
    }
}
