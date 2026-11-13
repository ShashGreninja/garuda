//! f03_engine_refactor. Several payees in one request on the daemon (D81): the saved
//! batching mode (A, B, B.1, B.2; D46) decides what fails together, the decider
//! (`multi::plan`) decides which payments share one `payChunk` call to the payer's
//! BatchPayer (or, with the wallet's 7702 opt-in, the wallet itself running the BatchExecutor,
//! D95), and the rest go as plain transfers. The first batch from a wallet deploys its
//! BatchPayer, or delegates the wallet, on its own card (`eip7702::delegate`).

use alloy_primitives::{Address, U256};
use engine_proto::Card;

use crate::batch::abi;
use crate::batch::chain::{Chain, Keys};
use crate::batch::run::{facts, max_fee};
use crate::batch::state::{self, Setup, SetupKind, State};
use crate::input::fmt_eth;
use crate::multi::flow::{chunk_id, plain_costs};
use crate::multi::plan::{Fact, Single, decide};
use crate::multi::settings::{self, Method, Mode, Settings};
use crate::store::Payer;
use crate::types::{Preflight, Receipt, ResolvedTx};
use crate::{cast, storage};

use super::Ctx;
use super::conn::{Conn, Stop, stop};
use super::pay::{RECEIPT_TRIES, approve_full};
use super::sign;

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
    /// The wallet's batching method: its BatchPayer, or itself under EIP-7702 (D95).
    pub method: Method,
    /// The payments batched together, in request order. At most one chunk: up to 100
    /// payees fit one transaction (D50).
    pub chunk: Vec<usize>,
    pub singles: Vec<(usize, Single)>,
    /// The payer's BatchPayer, once deployed.
    pub target: Option<Address>,
}

/// The saved mode applied to these payments. Reads the chain (which payees have code) and
/// the payer's BatchPayer, but sends nothing.
pub fn plan(ctx: &Ctx, payer: &Payer, txs: &[ResolvedTx]) -> Result<Plan, Stop> {
    let mode = Settings::load(&settings::path_for(&ctx.store_path))?.mode();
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
    let method = (Settings::load(&settings::path_for(&ctx.store_path))?)
        .method(&payer.name)
        .unwrap_or(Method::Contract);
    let mut target = None;
    if !chunk.is_empty() {
        // 7702 (D95): the wallet itself is the target once it runs the BatchExecutor.
        target = match method {
            Method::Delegated => (c.code(payer.address)?
                == abi::delegation_code(abi::executor_address()))
            .then_some(payer.address),
            Method::Contract => batch_payer(&c, &ctx.store_path, payer.address)?,
        };
    }
    Ok(Plan {
        mode,
        method,
        chunk,
        singles: d.singles,
        target,
    })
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

/// Gas for a BatchPayer token chunk, which can't be estimated before its `approve` is mined:
/// the pull, one `transfer` and one log per payment, with room for a costly token (D101).
fn token_chunk_gas(n: usize) -> u64 {
    100_000 + 80_000 * n as u64
}

/// The chunk labels a run's batches are logged under: ETH first, then one per token.
pub const CHUNK_LABELS: [&str; 9] = ["C1", "T1", "T2", "T3", "T4", "T5", "T6", "T7", "T8"];

/// The transactions to sign: one batch per asset in the chunk (ETH's `payChunk`, then each
/// token's `payTokenChunk`, D101), then each single. A token batch through the BatchPayer is
/// preceded by an `approve` of exactly its total, which carries no payment. An asset with
/// only one payment in the chunk goes on its own.
pub fn outs(
    ctx: &Ctx,
    plan: &Plan,
    run: &str,
    payer: &Payer,
    txs: &[ResolvedTx],
    pres: &[Preflight],
) -> Result<Vec<Out>, Stop> {
    let c = Chain {
        net: &ctx.net,
        keys: Keys::User,
    };
    let atomic = plan.mode != Mode::PerPayment;
    let cap = |gas: u64| -> Result<u64, Stop> {
        if gas > TX_GAS_CAP {
            return Err(stop(
                "bad_request",
                format!("the batch needs {gas} gas, over one transaction's limit"),
            ));
        }
        Ok(gas)
    };
    // B.2 logs and refunds a failed payment, which the success-path estimate leaves out
    // (D49): without headroom one failure could revert everyone.
    let headroom = |est: u64| if atomic { est } else { est + est / 10 + 15_000 };
    // The chunk by asset, in request order: ETH (None) and each token address.
    let mut groups: Vec<(Option<Address>, Vec<usize>)> = Vec::new();
    for &i in &plan.chunk {
        let key = txs[i].token.as_ref().map(|t| t.address);
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => v.push(i),
            None => groups.push((key, vec![i])),
        }
    }
    let mut outs = Vec::new();
    let mut alone = Vec::new();
    let mut label = CHUNK_LABELS[1..].iter();
    if let Some(target) = plan.target {
        for (asset, items) in groups {
            if items.len() < 2 {
                alone.extend(items);
                continue;
            }
            match asset {
                None => {
                    let list: Vec<(Address, U256)> = (items.iter())
                        .map(|&i| (txs[i].payee_address, txs[i].amount_wei))
                        .collect();
                    let value = (list.iter()).fold(U256::ZERO, |a, (_, v)| a.saturating_add(*v));
                    let data = abi::pay_chunk_calldata(chunk_id(run, "C1"), &list, atomic);
                    let est = c
                        .estimate(target, &data, value, payer.address)
                        .map_err(|e| stop("preflight_failed", format!("{e:#}")))?;
                    outs.push(Out {
                        items,
                        to: target,
                        data,
                        value,
                        gas: cap(headroom(est))?,
                    });
                }
                Some(token) => {
                    let Some(l) = label.next() else {
                        // More tokens than labels: the rest go one by one.
                        alone.extend(items);
                        continue;
                    };
                    let list: Vec<(Address, U256)> = (items.iter())
                        .map(|&i| {
                            let t = txs[i].token.as_ref().map_or(U256::ZERO, |t| t.units);
                            (txs[i].payee_address, t)
                        })
                        .collect();
                    let total = (list.iter()).fold(U256::ZERO, |a, (_, v)| a.saturating_add(*v));
                    let data =
                        abi::pay_token_chunk_calldata(chunk_id(run, l), token, &list, atomic);
                    let gas = if plan.method == Method::Delegated {
                        // The wallet transfers its own tokens: estimated live.
                        headroom(
                            c.estimate(target, &data, U256::ZERO, payer.address)
                                .map_err(|e| stop("preflight_failed", format!("{e:#}")))?,
                        )
                    } else {
                        let approve = abi::erc20_call(abi::APPROVE_SIG, target, total);
                        let gas = c
                            .estimate(token, &approve, U256::ZERO, payer.address)
                            .map_err(|e| stop("preflight_failed", format!("{e:#}")))?;
                        outs.push(Out {
                            items: Vec::new(),
                            to: token,
                            data: approve,
                            value: U256::ZERO,
                            gas: (gas + gas / 5).max(abi::APPROVE_GAS_FLOOR),
                        });
                        headroom(token_chunk_gas(items.len()))
                    };
                    outs.push(Out {
                        items,
                        to: target,
                        data,
                        value: U256::ZERO,
                        gas: cap(gas)?,
                    });
                }
            }
        }
    } else {
        alone.extend(plan.chunk.iter().copied());
    }
    alone.extend(plan.singles.iter().map(|(i, _)| *i));
    alone.sort_unstable();
    for i in alone {
        outs.push(super::pay::single_out(i, &txs[i], &pres[i]));
    }
    Ok(outs)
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
    // One transaction per asset (D101); a request of ETH only reads as before.
    let mut assets: Vec<(&str, Vec<String>)> = Vec::new();
    for &i in &plan.chunk {
        let a = txs[i].token.as_ref().map_or("ETH", |t| t.symbol.as_str());
        match assets.iter_mut().find(|(k, _)| *k == a) {
            Some((_, v)) => v.push(name(i)),
            None => assets.push((a, vec![name(i)])),
        }
    }
    let several = assets.len() > 1 || assets.iter().any(|(a, _)| *a != "ETH");
    for (a, who) in &assets {
        lines.push(match (several, who.len()) {
            (false, _) => format!("One transaction: {}", who.join(", ")),
            (true, 1) => format!("Separate ({a}): {}", who[0]),
            (true, _) => format!("One transaction ({a}): {}", who.join(", ")),
        });
    }
    if assets.len() > 1 {
        lines.push(
            "Each asset is its own transaction: \"all or nothing\" holds within each, not across them."
                .into(),
        );
    }
    for (i, why) in &plan.singles {
        lines.push(format!("Separate: {} ({})", name(*i), why.reason()));
    }
    lines
}

/// Deploys the payer's BatchPayer on its own card, approved with the keystore password,
/// and records it. Only this wallet can call it.
pub fn deploy(c: &mut Conn, ctx: &Ctx, re: &str, payer: &Payer) -> Result<Option<Address>, Stop> {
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
        items: Vec::new(),
        // D96: the user can skip the deploy and send each payment on its own.
        separate_note: Some(
            "skip this setup and send each payment as its own transaction (more gas, no contract)"
                .into(),
        ),
    };
    let (signed, answer) = approve_full(c, (re, &ctx.store_path), payer, card, |key, ans| {
        if ans.separate {
            return Ok(Vec::new());
        }
        sign::sign(key, &unsigned)
            .map(|s| vec![s])
            .map_err(|e| stop("signing_failed", format!("{e:#}")))
    })?;
    if answer.separate {
        return Ok(None);
    }
    let hash = cast::publish(net, &signed[0])?;
    let receipt = cast::wait_receipt(net, &hash, RECEIPT_TRIES).map_err(|e| {
        stop(
            "unknown_outcome",
            format!("the BatchPayer deploy {hash} has no receipt yet ({e:#}); try again later"),
        )
    })?;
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
    Ok(Some(contract))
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
        let contract = State::load(&state::path_for(store_path))?
            .setup(ctx_net.chain_id, payer)
            .map(|s| s.contract);
        let Some((_, logs)) = c.receipt_with_logs(&receipt.tx_hash)? else {
            return Ok(None);
        };
        // The BatchPayer emits a batch's logs; under 7702 the wallet itself does (D95).
        // One transaction carries one chunk: ETH's ("C1") or a token's ("T1".., D101).
        Ok(CHUNK_LABELS.iter().find_map(|l| {
            let id = chunk_id(run, l);
            contract
                .and_then(|e| abi::chunk_outcome(&logs, e, id))
                .or_else(|| abi::chunk_outcome(&logs, payer, id))
        }))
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
            method: Method::Contract,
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
