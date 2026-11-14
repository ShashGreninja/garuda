//! A `request` over the socket: ask someone to pay the user, then mark it paid or cancel it.
//! Nothing is signed or sent. A create resolves both sides, shows a confirm built from
//! resolved data only, records the request and returns an EIP-681 payment link. The engine
//! doesn't watch the chain: the user says when it was paid (`mark_paid`) or drops it
//! (`cancel`), each on a confirm.

use alloy_primitives::{Address, U256};
use engine_proto::{Answer, ConfigLine, Prompt};
use serde_json::json;

use crate::input::fmt_eth;
use crate::store::Store;
use crate::types::{PayeeRef, PaymentRequest};
use crate::{resolve, storage};

use super::Ctx;
use super::conn::{Conn, Outcome, stop};

fn line(text: String) -> ConfigLine {
    ConfigLine {
        text,
        needs_password: false,
    }
}

/// A history address (lowercase) as the cards show it: checksummed.
fn checksummed(a: &str) -> String {
    a.parse::<Address>()
        .map_or(a.to_string(), |a| a.to_string())
}

pub fn run(c: &mut Conn, ctx: &Ctx, re: &str, req: PaymentRequest, run: &str) -> Outcome {
    match req {
        PaymentRequest::Create {
            wallet,
            counterparty,
            amount_wei,
        } => create(c, ctx, re, (&wallet, &counterparty, amount_wei), run),
        PaymentRequest::MarkPaid { id } => settle(c, ctx, re, id, "paid"),
        PaymentRequest::Cancel { id } => settle(c, ctx, re, id, "cancelled"),
    }
}

fn create(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    (wallet, counterparty, amount_wei): (&str, &PayeeRef, U256),
    run: &str,
) -> Outcome {
    let store = Store::open(&ctx.store_path)?;
    let wallet = store.data.payer(wallet).cloned().ok_or_else(|| {
        stop(
            "unknown_payer",
            format!("no wallet called \"{wallet}\"; add one first"),
        )
    })?;
    let mut ens_line = None;
    let (address, name) = match resolve::lookup(counterparty, &store.data) {
        resolve::Lookup::Saved(p) => (p.address, Some(p.name)),
        resolve::Lookup::UnknownName(name) => {
            return Err(stop(
                "unknown_payee",
                format!("\"{name}\" is not a saved payee; add it first"),
            ));
        }
        resolve::Lookup::UnknownAddress(a) => (a, None),
        // As for a payment (D106): looked up on Sepolia only, and the confirm says how.
        resolve::Lookup::UnknownEns(n) => {
            let r = crate::ens::resolve(&ctx.net, &n).map_err(|e| {
                let code = if ctx.net.chain_id == crate::ens::SEPOLIA {
                    "unknown_payee"
                } else {
                    "unsupported"
                };
                stop(code, format!("{e:#}"))
            })?;
            ens_line = Some(r.line());
            let saved = store
                .data
                .payee_by_address(r.address)
                .map(|p| p.name.clone());
            (r.address, saved)
        }
    };
    if address == wallet.address {
        return Err(stop(
            "bad_request",
            "the counterparty is the receiving wallet itself",
        ));
    }

    let amount = fmt_eth(amount_wei);
    let from = match &name {
        Some(n) => format!("{n} ({address})"),
        None => format!("{address} (not a saved payee)"),
    };
    let mut lines = vec![
        line(format!("Request {amount} ETH on {}", ctx.net.name)),
        line(format!("From: {from}")),
        line(format!("Into: {} ({})", wallet.name, wallet.address)),
        line("Nothing leaves your wallet; this only creates a payment link.".into()),
    ];
    if let Some(l) = ens_line {
        lines.insert(2, line(l));
    }
    if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
        return Err(stop("declined", "the user declined the request"));
    }

    // EIP-681: pay `value` wei to this address on this chain.
    let uri = format!(
        "ethereum:{}@{}?value={amount_wei}",
        wallet.address, ctx.net.chain_id
    );
    let id =
        storage::Writer::open(&ctx.db_path)?.add_payment_request(&storage::NewPaymentRequest {
            run_id: run,
            chain_id: ctx.net.chain_id,
            wallet_name: &wallet.name,
            to_address: wallet.address,
            counterparty_name: name.as_deref(),
            counterparty_address: address,
            amount_wei,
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

/// `mark_paid` (`status` "paid") or `cancel` ("cancelled") of a pending request, on a
/// confirm. The user's word only: the engine checks nothing on chain.
fn settle(c: &mut Conn, ctx: &Ctx, re: &str, id: i64, status: &str) -> Outcome {
    let chain_id = ctx.net.chain_id;
    let mut history = storage::Writer::open(&ctx.db_path)?;
    let rows = history.payment_requests(chain_id, None)?;
    let r = rows.iter().find(|r| r.id == id).ok_or_else(|| {
        stop(
            "not_found",
            format!("there is no payment request #{id} on {}", ctx.net.name),
        )
    })?;
    if r.status != "pending" {
        return Err(stop(
            "not_pending",
            format!("payment request #{id} is already {}", r.status),
        ));
    }
    let amount = fmt_eth(U256::from_str_radix(&r.amount_wei, 10).unwrap_or_default());
    let address = checksummed(&r.counterparty_address);
    let from = match &r.counterparty_name {
        Some(n) => format!("{n} ({address})"),
        None => format!("{address} (not a saved payee)"),
    };
    let (verb, note) = if status == "paid" {
        (
            "Mark as paid",
            "Only your word: the engine doesn't check the chain for this payment.",
        )
    } else {
        (
            "Cancel",
            "The link still works if they pay it; the request is just closed.",
        )
    };
    let lines = vec![
        line(format!("{verb}: payment request #{id} for {amount} ETH")),
        line(format!("From: {from}")),
        line(format!(
            "Into: {} ({})",
            r.wallet_name,
            checksummed(&r.to_address)
        )),
        line(note.into()),
    ];
    if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
        return Err(stop("declined", "the user left the request open"));
    }
    if !history.settle_payment_request(chain_id, id, status)? {
        return Err(stop(
            "not_pending",
            format!("payment request #{id} was closed meanwhile"),
        ));
    }
    Ok((
        format!("payment request #{id} {status}"),
        json!({"id": id, "status": status}),
    ))
}
