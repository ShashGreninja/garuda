//! A `request` over the socket: ask someone to pay the user. Nothing is signed or sent.
//! Resolve both sides, show a confirm built from resolved data only, record the request and
//! return an EIP-681 payment link.

use engine_proto::{Answer, ConfigLine, Prompt};
use serde_json::json;

use crate::input::fmt_eth;
use crate::store::{self, Store};
use crate::types::PaymentRequest;
use crate::{resolve, storage};

use super::Ctx;
use super::conn::{Conn, Outcome, stop};

fn line(text: String) -> ConfigLine {
    ConfigLine {
        text,
        needs_password: false,
    }
}

pub fn create(c: &mut Conn, ctx: &Ctx, re: &str, req: PaymentRequest, run: &str) -> Outcome {
    let store = Store::open(&ctx.store_path)?;
    let wallet = store.data.payer(&req.wallet).cloned().ok_or_else(|| {
        stop(
            "unknown_payer",
            format!("no wallet called \"{}\"; add one first", req.wallet),
        )
    })?;
    let (counterparty_addr, saved) = match resolve::lookup(&req.counterparty, &store.data) {
        resolve::Lookup::Saved(p) => (p.address, Some(p)),
        resolve::Lookup::UnknownName(name) => {
            return Err(stop(
                "unknown_payee",
                format!("\"{name}\" is not a saved payee; add it first"),
            ));
        }
        resolve::Lookup::UnknownAddress(a) => (a, None),
    };
    // `build` fills in the names and addresses of both sides. Its caps and weekly totals
    // belong to payments going out and aren't used here.
    let tx = resolve::build(
        &wallet,
        counterparty_addr,
        saved.as_ref(),
        req.amount_wei,
        &store.data,
        ctx.net.chain_id,
        store::now(),
    );
    if tx.payee_address == tx.payer_address {
        return Err(stop(
            "bad_request",
            "the counterparty is the receiving wallet itself",
        ));
    }

    let amount = fmt_eth(req.amount_wei);
    let counterparty = match &tx.payee_name {
        Some(n) => format!("{n} ({})", tx.payee_address),
        None => format!("{} (not a saved payee)", tx.payee_address),
    };
    let lines = vec![
        line(format!("Request {amount} ETH on {}", ctx.net.name)),
        line(format!("From: {counterparty}")),
        line(format!("Into: {} ({})", tx.payer_name, tx.payer_address)),
        line("Nothing leaves your wallet; this only creates a payment link.".into()),
    ];
    if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
        return Err(stop("declined", "the user declined the request"));
    }

    // EIP-681: pay `value` wei to this address on this chain.
    let uri = format!(
        "ethereum:{}@{}?value={}",
        tx.payer_address, ctx.net.chain_id, req.amount_wei
    );
    let id =
        storage::Writer::open(&ctx.db_path)?.add_payment_request(&storage::NewPaymentRequest {
            run_id: run,
            chain_id: ctx.net.chain_id,
            wallet_name: &tx.payer_name,
            to_address: tx.payer_address,
            counterparty_name: tx.payee_name.as_deref(),
            counterparty_addr: tx.payee_address,
            amount_wei: req.amount_wei,
            uri: &uri,
        })?;
    Ok((
        format!("payment request #{id} created: {uri}"),
        json!({
            "id": id,
            "uri": uri,
            "amount_eth": amount,
            "asset": "ETH",
            "network": ctx.net.name,
            "chain_id": ctx.net.chain_id,
        }),
    ))
}
