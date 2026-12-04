//! Moving everything out of a locked wallet (D226): the way out after a keystore or its
//! password may have leaked. One card, signed with that wallet's keystore password, sends
//! every USDC and USDT it holds and all its ETH but the gas to another of the user's own
//! wallets, picked on an engine prompt (never from request text), and removes its EIP-7702
//! delegation so no scheduled payment can be collected from it any more.
//!
//! The wallet must be locked first, so nothing else can be signed for it meanwhile; this is
//! the one flow that signs for a locked wallet. The transfers are simulated before the card
//! and again before signing (D223): anything but "the old wallet loses it, the new one gets
//! it" stops it.

use alloy_primitives::{Address, U256};
use engine_proto::{Answer, ModeOption, Prompt};
use serde_json::json;

use crate::batch::run::max_fee;
use crate::input::fmt_eth;
use crate::store::{self, Payer, Store};
use crate::types::{Asset, TOKENS};
use crate::{cast, policy, storage};

use super::conn::{Conn, Outcome, stop};
use super::recurring::{self, Plan, Unsigned};
use super::simulate::{self, Delta, ETH_EMITTER};
use super::{Ctx, pay};

pub fn move_out(c: &mut Conn, ctx: &Ctx, re: &str, name: &str) -> Outcome {
    let net = &ctx.net;
    let store = Store::open(&ctx.store_path)?;
    let mut history = storage::Writer::open(&ctx.db_path)?;
    let from = store
        .data
        .payer(name)
        .cloned()
        .ok_or_else(|| stop("unknown_payer", format!("no wallet called \"{name}\"")))?;
    if !from.locked {
        return Err(stop(
            "bad_request",
            format!("lock \"{name}\" first: moving out is for a wallet you have locked"),
        ));
    }
    if from.ledger.is_some() {
        return Err(stop(
            "unsupported",
            "moving out of a Ledger wallet isn't built yet: its key never left the device",
        ));
    }
    let targets: Vec<Payer> = store
        .data
        .payers
        .iter()
        .filter(|p| p.address != from.address && !p.locked)
        .cloned()
        .collect();
    if targets.is_empty() {
        return Err(stop(
            "bad_request",
            "there is no other unlocked wallet to move to: add or unlock one first",
        ));
    }
    let options = targets
        .iter()
        .map(|p| ModeOption {
            code: p.name.clone(),
            label: format!("{} ({:#x})", p.name, p.address),
            example: format!("Everything in \"{}\" goes to {:#x}", from.name, p.address),
            estimate: None,
        })
        .collect();
    let title = format!(
        "Move everything out of \"{}\" to which of your wallets?",
        from.name
    );
    let choice = match c.ask(
        re,
        Prompt::Mode {
            title,
            options,
            saved: None,
        },
    )? {
        Answer::Choice { choice, .. } => choice,
        _ => return Err(stop("declined", "the user cancelled")),
    };
    let to = targets
        .into_iter()
        .find(|p| p.name == choice)
        .ok_or_else(|| stop("bad_request", "that isn't one of the offered wallets"))?;

    let ch = recurring::chain(net);
    let fee = max_fee(&ch)?;
    let tip = cast::priority_fee(net, fee)?;
    let nonce = cast::nonce(net, from.address)?;
    let delegated = !ch.code(from.address)?.is_empty();
    let mut plan = Plan {
        payer: &from,
        nonce,
        fee,
        tip,
        txs: Vec::new(),
    };
    let (mut whats, mut notes, mut calls) = (Vec::new(), Vec::new(), Vec::new());
    let mut want = simulate::Movements::new();
    let mut gas_total = 0u64;
    // The delegation removal goes last: an EIP-7702 transaction uses two nonces (its own and
    // its authorization's), so anything after it would be signed with a stale one. Its gas is
    // held back from the ETH moved.
    if delegated {
        gas_total += recurring::REVOKE_GAS;
    }
    let mut moves = |asset: Asset, emitter: Address, amount: U256| {
        want.insert((emitter, from.address), Delta::Out(amount));
        want.insert((emitter, to.address), Delta::In(amount));
        whats.push(format!("Moving {} to \"{}\"", asset.show(amount), to.name));
        notes.push(format!(
            "{} from \"{}\" to your wallet \"{}\" ({:#x})",
            asset.show(amount),
            from.name,
            to.name,
            to.address
        ));
    };
    for t in TOKENS {
        let Some(token) = cast::token_address(net, t) else {
            continue;
        };
        // A token not deployed on this network holds nothing to move.
        if ch.code(token)?.is_empty() {
            continue;
        }
        let held = cast::token_balance(net, token, from.address)?;
        if held.is_zero() {
            continue;
        }
        let data = cast::transfer_data(to.address, held);
        let gas = recurring::with_margin(ch.estimate(token, &data, U256::ZERO, from.address)?);
        let n = nonce + plan.txs.len() as u64;
        plan.txs.push(Unsigned::Ready(cast::mktx_call(
            net,
            from.address,
            Some(token),
            &data,
            U256::ZERO,
            gas,
            fee,
            tip,
            n,
        )?));
        gas_total += gas;
        calls.push(simulate::Call {
            from: from.address,
            to: token,
            data,
            value: U256::ZERO,
            gas,
        });
        moves(Asset::Token(t), token, held);
    }
    // ETH last: everything but what the gas of all of these can cost.
    let eth_gas =
        recurring::with_margin(ch.estimate(to.address, &[], U256::from(1u64), from.address)?);
    gas_total += eth_gas;
    let balance = ch.balance(from.address)?;
    let max_cost = U256::from(gas_total).saturating_mul(fee);
    let value = balance.saturating_sub(max_cost);
    if !value.is_zero() {
        let n = nonce + plan.txs.len() as u64;
        plan.txs.push(Unsigned::Ready(cast::mktx_call(
            net,
            from.address,
            Some(to.address),
            &[],
            value,
            eth_gas,
            fee,
            tip,
            n,
        )?));
        calls.push(simulate::Call {
            from: from.address,
            to: to.address,
            data: Vec::new(),
            value,
            gas: eth_gas,
        });
        moves(Asset::Eth, ETH_EMITTER, value);
        notes.push(
            "Gas is charged at the network's price, below the most shown here: a little ETH can stay behind."
                .to_string(),
        );
    }
    if delegated {
        plan.txs.push(Unsigned::SetCode {
            to: from.address,
            data: Vec::new(),
            gas: recurring::REVOKE_GAS,
            delegate_to: Address::ZERO,
        });
        whats.push("Removing the EIP-7702 delegation".to_string());
        notes.push(
            "Last, removes this wallet's EIP-7702 delegation: no scheduled payment can be collected from it any more."
                .to_string(),
        );
    }
    if plan.txs.is_empty() {
        return Err(stop(
            "bad_request",
            format!(
                "nothing to move: \"{}\" holds no ETH above the gas, no USDC and no USDT, and has no delegation",
                from.name
            ),
        ));
    }

    // The transfers, simulated (D223). The delegation removal isn't: eth_simulateV1 can't
    // carry an authorization list, and it moves nothing.
    let name_of = |a: Address| {
        if a == from.address {
            format!("{} (locked)", from.name)
        } else if a == to.address {
            format!("{} ({:#x})", to.name, to.address)
        } else {
            format!("{a:#x}")
        }
    };
    let simulated = if calls.is_empty() {
        None
    } else {
        let outcome = simulate::run(net, &calls).map_err(|e| {
            stop(
                "simulation_failed",
                format!("simulating on the node: {e:#}"),
            )
        })?;
        match &outcome {
            simulate::Outcome::Reverted { call, reason } => {
                return Err(stop(
                    "simulation_failed",
                    format!(
                        "simulated on the node, transfer {} would fail ({reason}); nothing was signed",
                        call + 1
                    ),
                ));
            }
            simulate::Outcome::Ran(e) => {
                let d = simulate::differences(&want, e, net, &name_of);
                if !d.is_empty() {
                    return Err(stop(
                        "policy_denied",
                        format!(
                            "simulated on the node, moving out would do more than move your funds: {}. Nothing was signed",
                            d.join("; ")
                        ),
                    ));
                }
            }
            simulate::Outcome::Unavailable => {}
        }
        Some(outcome)
    };

    notes.push(
        "Only to a wallet that is yours. The locked wallet stays locked afterwards.".to_string(),
    );
    notes.push(policy::card_line());
    let mut card = recurring::card(net, &from, balance, max_cost, notes);
    if let Some(o) = &simulated {
        card.simulation = simulate::lines(o, net, &name_of);
    }
    // The one flow that signs for a locked wallet: the wallet is passed as unlocked here on
    // purpose, and only to sign these transactions.
    let signer = Payer {
        locked: false,
        ..from.clone()
    };
    let raws = pay::approve_with_key(c, (re, &ctx.store_path), &signer, card, |key| {
        if let Some(first) = &simulated {
            pay::resimulate(net, &calls, first)?;
        }
        plan.sign_all(key, net.chain_id)
    })?;
    let record = json!({ "approver": c.peer, "move_out_to": format!("{:#x}", to.address) });
    let receipts = recurring::send_all(
        c,
        ctx,
        re,
        (&mut history, &store),
        &from,
        &raws,
        &whats,
        &record,
    )?;
    let hashes: Vec<String> = receipts.iter().map(|r| r.tx_hash.clone()).collect();
    if delegated {
        let hash = hashes.last().cloned().unwrap_or_default();
        let at = store::now();
        let payer_hex = format!("{:#x}", from.address);
        for m in history.mandates(net.chain_id, Some(&payer_hex))? {
            if matches!(m.status.as_str(), "active" | "paused") {
                history.mandate_event(
                    (net.chain_id, &m.payer_address),
                    m.mandate_id,
                    "revoked",
                    &hash,
                    None,
                    c.peer.as_deref(),
                    at,
                )?;
            }
        }
    }
    Ok((
        format!(
            "moved everything out of \"{}\" to \"{}\" ({} ETH and the tokens above)",
            from.name,
            to.name,
            fmt_eth(value)
        ),
        json!({
            "from": from.name,
            "to": to.name,
            "txs": hashes,
            "delegation_removed": delegated,
        }),
    ))
}
