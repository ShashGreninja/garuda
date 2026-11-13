//! policy-engine-daemon-intents-remaining. `swap` (D101): Uniswap v3's SwapRouter02 on
//! Sepolia, signed in the daemon on one card.
//!
//! The quote is QuoterV2's best fee tier; the saved slippage (`admin slippage`, default 50
//! basis points) sets the least the swap may return (exact sell) or the most it may take
//! (exact buy). What is sold counts against the wallet's caps at its ETH value, with the
//! router as the payee (it has no caps of its own). A token sold is approved to the router
//! for exactly the amount on the same card; an exact buy resets that approval after, so no
//! allowance is left standing. The swap runs inside `multicall(deadline, ...)`, so a
//! transaction held back past the stale window reverts instead of filling late.

use alloy_primitives::{Address, U256, address};
use serde_json::json;

use crate::batch::abi;
use crate::batch::chain::Chain;
use crate::batch::run::max_fee;
use crate::input::fmt_eth;
use crate::multi::settings::{self, Settings};
use crate::store::{self, Store};
use crate::tokens::{self, Token, uniswap};
use crate::types::TokenPay;
use crate::{cast, resolve, storage};

use super::conn::{Conn, Outcome, Stop, stop};
use super::recurring::{Plan, Unsigned, card, chain, send_all};
use super::{Ctx, batch, pay, token_or_eth};

/// SwapRouter02's "this contract" recipient: the output stays in the router to be unwrapped.
const ADDRESS_THIS: Address = address!("0000000000000000000000000000000000000002");
/// A swap's gas when it can't be estimated before its approve is mined.
const SWAP_GAS: u64 = 350_000;
/// A swap must be mined within the stale window (D91), or it reverts.
const DEADLINE_SECS: u64 = 600;
const BPS: u64 = 10_000;

/// The validated `swap` fields (input/declared.rs).
pub struct Request {
    pub payer: String,
    pub sell: String,
    pub buy: String,
    pub exact_sell: bool,
    pub amount: String,
}

fn calldata(ch: &Chain, sig: &str, args: &[&str]) -> Result<Vec<u8>, Stop> {
    let mut a = vec!["calldata", sig];
    a.extend_from_slice(args);
    let hex = ch.read(&a)?;
    alloy_primitives::hex::decode(hex.trim())
        .map_err(|e| stop("bad_request", format!("encoding {sig}: {e}")))
}

pub fn run(c: &mut Conn, ctx: &Ctx, re: &str, r: Request, sha256: String, run: &str) -> Outcome {
    let net = &ctx.net;
    if net.chain_id != tokens::SEPOLIA {
        return Err(Stop {
            code: "unsupported",
            message: format!(
                "swaps go through Uniswap v3 on Sepolia; {} has none",
                net.name
            ),
            data: json!({ "intent": "swap" }),
        });
    }
    let mut store = Store::open(&ctx.store_path)?;
    store.request = Some(sha256);
    let payer = store
        .data
        .payer(&r.payer)
        .cloned()
        .ok_or_else(|| stop("unknown_payer", format!("no wallet called \"{}\"", r.payer)))?;
    let (sell, buy): (Token, Token) = (
        token_or_eth(ctx, &store.data, &r.sell)?,
        token_or_eth(ctx, &store.data, &r.buy)?,
    );
    if sell.address == buy.address {
        return Err(stop(
            "bad_request",
            "ETH and WETH are the same asset here: wrapping isn't a swap",
        ));
    }
    let (sell_eth, buy_eth) = (r.sell == "ETH", r.buy == "ETH");
    let bps = U256::from(Settings::load(&settings::path_for(&ctx.store_path))?.slippage_bps());
    let bad = |e: anyhow::Error| stop("bad_request", format!("{e:#}"));
    let unpriced = |e: anyhow::Error| Stop {
        code: "unsupported",
        message: format!("{e:#}"),
        data: json!({ "intent": "swap" }),
    };
    // What goes in (exactly, or at most) and what comes out (at least, or exactly).
    let (amount_in, amount_out, fee) = if r.exact_sell {
        let a = tokens::units(&r.amount, sell.decimals).map_err(bad)?;
        let q = tokens::quote_in(net, sell.address, buy.address, a).map_err(unpriced)?;
        (
            a,
            q.amount * (U256::from(BPS) - bps) / U256::from(BPS),
            q.fee,
        )
    } else {
        let a = tokens::units(&r.amount, buy.decimals).map_err(bad)?;
        let q = tokens::quote_out(net, sell.address, buy.address, a).map_err(unpriced)?;
        let max = (q.amount * (U256::from(BPS) + bps)).div_ceil(U256::from(BPS));
        (max, a, q.fee)
    };
    if amount_out.is_zero() {
        return Err(stop(
            "bad_request",
            "the quote returns nothing for that amount",
        ));
    }
    // The wallet's caps, at the ETH value of what may be sold (D101).
    let value = tokens::eth_value(net, &sell, amount_in).map_err(unpriced)?;
    let mut txs = vec![resolve::build(
        &payer,
        uniswap::SWAP_ROUTER_02,
        None,
        value,
        &store.data,
        net.chain_id,
        store::now(),
    )];
    txs[0].payee_name = Some("uniswap".into());
    let mut history = storage::Writer::open(&ctx.db_path)?;
    let reserved = history.reserved_wallet(net.chain_id, payer.address, store::now())?;
    txs[0].wallet_week_total_wei = txs[0].wallet_week_total_wei.saturating_add(reserved);
    pay::override_caps(c, re, &mut store, &mut txs)?;

    let ch = chain(net);
    if !sell_eth {
        let held = tokens::balance(net, sell.address, payer.address)?;
        if held < amount_in {
            return Err(stop(
                "preflight_failed",
                format!(
                    "\"{}\" holds {} {}; this swap can need {}",
                    payer.name,
                    tokens::fmt(held, sell.decimals),
                    sell.symbol,
                    tokens::fmt(amount_in, sell.decimals)
                ),
            ));
        }
    }

    // The router calls, inside one multicall with a deadline.
    let me = payer.address.to_string();
    let recipient = if buy_eth { ADDRESS_THIS } else { payer.address };
    let mut inner: Vec<Vec<u8>> = vec![if r.exact_sell {
        calldata(
            &ch,
            "exactInputSingle((address,address,uint24,address,uint256,uint256,uint160))",
            &[&format!(
                "({},{},{fee},{recipient},{amount_in},{amount_out},0)",
                sell.address, buy.address
            )],
        )?
    } else {
        calldata(
            &ch,
            "exactOutputSingle((address,address,uint24,address,uint256,uint256,uint160))",
            &[&format!(
                "({},{},{fee},{recipient},{amount_out},{amount_in},0)",
                sell.address, buy.address
            )],
        )?
    }];
    if buy_eth {
        inner.push(calldata(
            &ch,
            "unwrapWETH9(uint256,address)",
            &[&amount_out.to_string(), &me],
        )?);
    }
    if sell_eth && !r.exact_sell {
        // What an exact buy didn't use comes back.
        inner.push(calldata(&ch, "refundETH()", &[])?);
    }
    let list = format!(
        "[{}]",
        inner
            .iter()
            .map(|d| format!("0x{}", alloy_primitives::hex::encode(d)))
            .collect::<Vec<_>>()
            .join(",")
    );
    let deadline = (store::now() + DEADLINE_SECS).to_string();
    let swap = calldata(&ch, "multicall(uint256,bytes[])", &[&deadline, &list])?;
    let eth_in = if sell_eth { amount_in } else { U256::ZERO };

    let fee_cap = max_fee(&ch)?;
    let tip = cast::priority_fee(net, fee_cap)?;
    let nonce = cast::nonce(net, payer.address)?;
    let mut steps: Vec<(Address, Vec<u8>, U256, u64, String)> = Vec::new();
    if !sell_eth {
        let approve = abi::erc20_call(abi::APPROVE_SIG, uniswap::SWAP_ROUTER_02, amount_in);
        let gas = ch.estimate(sell.address, &approve, U256::ZERO, payer.address)?;
        steps.push((
            sell.address,
            approve,
            U256::ZERO,
            (gas + gas / 5).max(abi::APPROVE_GAS_FLOOR),
            format!(
                "Approving {} {} to the router",
                tokens::fmt(amount_in, sell.decimals),
                sell.symbol
            ),
        ));
    }
    let swap_gas = if sell_eth {
        let est = ch.estimate(uniswap::SWAP_ROUTER_02, &swap, eth_in, payer.address)?;
        est + est / 4
    } else {
        SWAP_GAS
    };
    steps.push((
        uniswap::SWAP_ROUTER_02,
        swap,
        eth_in,
        swap_gas,
        format!("Swapping {} for {}", sell.symbol, buy.symbol),
    ));
    if !sell_eth && !r.exact_sell {
        let reset = abi::erc20_call(abi::APPROVE_SIG, uniswap::SWAP_ROUTER_02, U256::ZERO);
        let gas = ch.estimate(sell.address, &reset, U256::ZERO, payer.address)?;
        steps.push((
            sell.address,
            reset,
            U256::ZERO,
            (gas + gas / 5).max(abi::APPROVE_GAS_FLOOR),
            "Resetting the router's allowance to 0".into(),
        ));
    }
    let gas_total: u64 = steps.iter().map(|s| s.3).sum();
    let max_cost = U256::from(gas_total).saturating_mul(fee_cap);
    let balance = ch.balance(payer.address)?;
    if balance < eth_in.saturating_add(max_cost) {
        return Err(stop(
            "preflight_failed",
            format!(
                "\"{}\" has {} ETH; this swap and its gas can need {} ETH",
                payer.name,
                fmt_eth(balance),
                fmt_eth(eth_in.saturating_add(max_cost))
            ),
        ));
    }
    let mut plan = Plan {
        payer: &payer,
        nonce,
        fee: fee_cap,
        tip,
        txs: Vec::new(),
    };
    for (n, (to, data, v, gas, _)) in steps.iter().enumerate() {
        plan.txs.push(Unsigned::Ready(cast::mktx_call(
            net,
            payer.address,
            Some(*to),
            data,
            *v,
            *gas,
            fee_cap,
            tip,
            nonce + n as u64,
        )?));
    }

    // The card: engine-written lines from resolved data only.
    let show = |a: U256, t: &Token| format!("{} {}", tokens::fmt(a, t.decimals), t.symbol);
    let pct = |b: U256| format!("{}%", b.to::<u64>() as f64 / 100.0);
    let mut notes = vec![
        if r.exact_sell {
            format!(
                "Swap {} for at least {}",
                show(amount_in, &sell),
                show(amount_out, &buy)
            )
        } else {
            format!(
                "Buy exactly {} for at most {}",
                show(amount_out, &buy),
                show(amount_in, &sell)
            )
        },
        format!(
            "Price from Uniswap v3 on Sepolia (QuoterV2, fee tier {}); the limit allows {} of price movement (change with `slippage`).",
            pct(U256::from(fee / 100)),
            pct(bps)
        ),
        format!(
            "Counts {} ETH against your wallet caps; the router is the payee.",
            fmt_eth(value)
        ),
        format!(
            "Must be mined within {} minutes, or it reverts and only gas is spent.",
            DEADLINE_SECS / 60
        ),
    ];
    notes.extend(steps.iter().map(|s| format!("Step: {}", s.4)));
    let mut card = card(net, &payer, balance, max_cost, notes);
    card.total_eth = fmt_eth(eth_in);
    card.notes.extend(pay::wallet_note(&txs));

    let raws = pay::approve_with_key(c, (re, &ctx.store_path), &payer, card, |key| {
        plan.sign_all(key, net.chain_id)
    })?;
    // Recorded before anything is sent: a pending row and ledger entry, so the cap counts
    // the swap whatever happens next.
    let token = (!sell_eth).then(|| TokenPay {
        symbol: sell.symbol.clone(),
        address: sell.address,
        decimals: sell.decimals,
        units: amount_in,
    });
    let memo = format!("swap {} -> {}", r.sell, r.buy);
    let row = history.reserve(&storage::NewTx {
        run_id: run,
        input_filename: None,
        input_filetype: Some("json"),
        chain_id: net.chain_id,
        network_name: net.name,
        payer_wallet_name: &payer.name,
        payer_address: payer.address,
        payee_address: uniswap::SWAP_ROUTER_02,
        payee_name: Some("uniswap"),
        payee_name_source: None,
        counterparty_type: Some("contract"),
        memo: Some(&memo),
        amount_wei: value,
        amount_gwei: crate::caps::amount_gwei(value).ok(),
        occurred_at: store::now(),
        overridden: !txs[0].cap_breaches.is_empty(),
        breaches: &txs[0].cap_breaches,
        tx_cap_wei: None,
        weekly_cap_wei: None,
        week_total_before_wei: txs[0].week_total_wei.saturating_sub(value),
        policy_version: storage::POLICY_VERSION,
        approver: c.peer.as_deref(),
        tags: &[storage::DEFAULT_TAG.to_string()],
        token: token.as_ref(),
    })?;
    let entry = store.reserve(&txs[0], net.chain_id)?;
    store.link(entry, &row)?;
    let swap_at = if sell_eth { 0 } else { 1 };
    let hash = cast::raw_tx_hash(&raws[swap_at])?;
    pay::record_hash(&mut history, &mut store, &row, entry, &hash);
    let whats: Vec<String> = steps.iter().map(|s| s.4.clone()).collect();
    let record = json!({ "approver": c.peer });
    // The approve and the swap decide the outcome; a reset after it is sent on its own, so
    // its failure can't make a swap that happened look undone.
    let upto = swap_at + 1;
    match send_all(
        c,
        ctx,
        re,
        (&mut history, &store),
        &payer,
        &raws[..upto],
        &whats[..upto],
        &record,
    ) {
        Ok(receipts) => {
            let r0 = &receipts[swap_at];
            batch::settle(
                &mut history,
                &mut store,
                (&row, Some(entry)),
                r0,
                (true, 1),
                None,
            )?;
            let mut message = format!("swapped ({})", r0.tx_hash);
            if raws.len() > upto
                && let Err(e) = send_all(
                    c,
                    ctx,
                    re,
                    (&mut history, &store),
                    &payer,
                    &raws[upto..],
                    &whats[upto..],
                    &record,
                )
            {
                message += &format!(
                    "; the router may keep an allowance of up to {} {} ({}): approve it 0 by hand",
                    tokens::fmt(amount_in, sell.decimals),
                    sell.symbol,
                    e.message
                );
            }
            Ok((
                message,
                json!({
                    "tx_hash": r0.tx_hash,
                    "sell": r.sell, "buy": r.buy, "fee_tier": fee,
                    "amount_in_max": tokens::fmt(amount_in, sell.decimals),
                    "amount_out_min": tokens::fmt(amount_out, buy.decimals),
                    "exact": if r.exact_sell { "sell" } else { "buy" },
                    "eth_value": fmt_eth(value),
                }),
            ))
        }
        Err(e) => {
            // Not sent, reverted or cancelled: nothing was swapped. Unknown: left pending,
            // so the cap keeps counting it until reconcile knows.
            if e.code != "unknown_outcome" {
                history.abandon(&row)?;
                store.settle_not_paid(entry)?;
            }
            Err(e)
        }
    }
}
