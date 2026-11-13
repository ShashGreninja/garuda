//! policy-engine-daemon-intents-remaining. EIP-7702 is a per-wallet opt-in (D95), and one
//! account has one delegate (D94).
//!
//! The first time a wallet would use 7702 (a batch with the 7702 method, or a recurring
//! payment the payee collects), the user is shown what 7702 risks and asked twice. The
//! answer is saved in `settings.json`; changing it later is `admin eip7702`, behind the
//! policy password. A "no" is saved too, so the wallet is not asked again.

use alloy_primitives::{Address, U256};
use engine_proto::{Answer, ConfigLine, Prompt};

use crate::batch::abi;
use crate::batch::run::max_fee;
use crate::cast;
use crate::input::fmt_eth;
use crate::multi::settings::{self, Method, Settings};
use crate::storage;
use crate::store::{Payer, Store};

use super::Ctx;
use super::conn::{Conn, Stop, stop};
use super::recurring::{Plan, Unsigned, card, chain, send_all, with_margin};
use super::{pay, policy_password};

/// The authorization-only self-send that points the account at the BatchExecutor.
const DELEGATE_GAS: u64 = 150_000;

/// What the user reads before allowing 7702 on a wallet. Engine text only.
pub const RISKS: [&str; 5] = [
    "EIP-7702 makes this wallet run contract code. That code can move everything the wallet holds, ETH and tokens, until the delegation is removed.",
    "A bug in the delegated contract is a bug in your wallet. The engine's contracts are small and tested, but not audited.",
    "Another app or site that gets you to sign a 7702 authorization replaces the engine's delegation, and its code then controls the wallet. Never sign one you didn't start here.",
    "A wallet has one delegate: 7702 batching and 7702 recurring payments can't be used on the same wallet at once (D94).",
    "Removing the delegation later is a transaction of its own (`revoke mandates`, or a batch method change).",
];

fn line(text: &str) -> ConfigLine {
    ConfigLine {
        text: text.into(),
        needs_password: false,
    }
}

/// Asks the warning, then the confirmation. True only when both are `Yes`.
fn ask_twice(c: &mut Conn, re: &str, payer: &str, why: &str) -> Result<bool, Stop> {
    let mut lines = vec![line(&format!(
        "Allow EIP-7702 on \"{payer}\"? Needed for: {why}."
    ))];
    lines.extend(RISKS.iter().map(|r| line(r)));
    if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
        return Ok(false);
    }
    let lines = vec![
        line(&format!(
            "Are you sure? \"{payer}\" will be allowed to run delegated contract code."
        )),
        line("This is saved for this wallet. Changing it later takes the policy password."),
    ];
    Ok(c.ask(re, Prompt::Confirm { lines })? == Answer::Yes)
}

/// Ok when `payer` may use 7702. Asks on first need and saves the answer; refuses after a
/// saved "no". Call with the store open (it holds the lock `settings.json` needs).
pub fn ensure(c: &mut Conn, re: &str, store: &Store, payer: &str, why: &str) -> Result<(), Stop> {
    let path = settings::path_for(store.path());
    let mut s = Settings::load(&path)?;
    match s.eip7702(payer) {
        Some(true) => Ok(()),
        Some(false) => Err(stop(
            "refused",
            format!(
                "\"{payer}\" doesn't use EIP-7702 (you said no). `eip7702 on {payer}` allows it, with the policy password"
            ),
        )),
        None => {
            let yes = ask_twice(c, re, payer, why)?;
            s.set_eip7702(payer, yes);
            s.save(&path)?;
            if yes {
                Ok(())
            } else {
                Err(stop(
                    "declined",
                    format!("EIP-7702 stays off for \"{payer}\"; nothing was sent"),
                ))
            }
        }
    }
}

/// `admin eip7702`: turning it on shows the warning twice; either way the policy password.
pub fn set(
    c: &mut Conn,
    re: &str,
    store: &mut Store,
    payer: &str,
    on: bool,
) -> Result<String, Stop> {
    if store.data.payer(payer).is_none() {
        return Err(stop(
            "unknown_payer",
            format!("no wallet called \"{payer}\""),
        ));
    }
    if on && !ask_twice(c, re, payer, "anything you choose to use it for")? {
        return Err(stop("declined", "EIP-7702 was left as it was"));
    }
    let what = if on { "allow" } else { "stop" };
    policy_password(
        c,
        re,
        store,
        &format!("{what} EIP-7702 on \"{payer}\""),
        vec![],
    )?;
    let path = settings::path_for(store.path());
    let mut s = Settings::load(&path)?;
    s.set_eip7702(payer, on);
    if !on && s.method(payer) == Some(Method::Delegated) {
        s.set_method(payer, Method::Contract);
    }
    s.save(&path)?;
    Ok(if on {
        format!("EIP-7702 is allowed on \"{payer}\"")
    } else {
        format!(
            "EIP-7702 is off for \"{payer}\"; a delegation already on chain stays until it is revoked"
        )
    })
}

/// D94: the wallet's live 7702 mandates, which 7702 batching would orphan.
pub fn live_mandates(ctx: &Ctx, payer: Address) -> Result<usize, Stop> {
    let history = storage::Writer::open(&ctx.db_path)?;
    Ok(history
        .mandates(ctx.net.chain_id, Some(&format!("{payer:#x}")))?
        .iter()
        .filter(|m| m.contract_address.is_none())
        .filter(|m| matches!(m.status.as_str(), "active" | "paused"))
        .count())
}

/// D94, for a 7702 batch: refused while the wallet has live 7702 mandates.
pub fn batching_allowed(ctx: &Ctx, payer: &Payer) -> Result<(), Stop> {
    let n = live_mandates(ctx, payer.address)?;
    if n > 0 {
        return Err(stop(
            "refused",
            format!(
                "\"{}\" has {n} recurring payment(s) its payees collect through EIP-7702; a wallet has one delegate, so it can't also batch with 7702. Batch with the BatchPayer (`batch method {} contract`), or end those payments first",
                payer.name, payer.name
            ),
        ));
    }
    Ok(())
}

/// D94, for 7702 recurring payments: refused while the wallet batches with 7702.
pub fn mandates_allowed(store: &Store, payer: &Payer) -> Result<(), Stop> {
    let s = Settings::load(&settings::path_for(store.path()))?;
    if s.method(&payer.name) == Some(Method::Delegated) {
        return Err(stop(
            "refused",
            format!(
                "\"{}\" batches with EIP-7702; a wallet has one delegate, so its payees can't also collect through it. Use `method: \"batch_payer\"`, or batch with the BatchPayer (`batch method {} contract`)",
                payer.name, payer.name
            ),
        ));
    }
    Ok(())
}

/// The one-time setup for 7702 batching, on its own card: deploys the shared BatchExecutor
/// if this chain has none, then points the account at it (an authorization-only self-send).
/// `None` when the user switched the card to one transaction per payment instead (D96).
pub fn delegate(
    c: &mut Conn,
    ctx: &Ctx,
    re: &str,
    store: &Store,
    payer: &Payer,
) -> Result<Option<Address>, Stop> {
    let net = &ctx.net;
    let ch = chain(net);
    let exec = abi::executor_address();
    let code = ch.code(exec)?;
    if !code.is_empty() && code != abi::bytes(abi::BATCH_EXECUTOR_RUNTIME) {
        return Err(stop(
            "unsupported",
            format!("{exec} holds code that is not the engine's BatchExecutor"),
        ));
    }
    let fee = max_fee(&ch)?;
    let tip = cast::priority_fee(net, fee)?;
    let nonce = cast::nonce(net, payer.address)?;
    let mut plan = Plan {
        payer,
        nonce,
        fee,
        tip,
        txs: Vec::new(),
    };
    let mut gas_total = 0u64;
    let mut what = Vec::new();
    let mut notes = vec![
        "One-time setup: this wallet will run the engine's BatchExecutor through an EIP-7702 delegation, so payments to several payees can go in one transaction.".to_string(),
        "Only the wallet itself can make it pay. No payment is sent with this card; the payments' card comes next.".into(),
    ];
    if code.is_empty() {
        let calldata = abi::executor_deploy_calldata();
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
        what.push("Deploying the BatchExecutor".to_string());
        notes.push(
            "First on this network: one more transaction deploys the shared BatchExecutor.".into(),
        );
    }
    if ch.code(payer.address)? == abi::delegation_code(abi::mandate_executor_address()) {
        notes.push("It replaces the wallet's MandateExecutor delegation, which has no live recurring payments.".into());
    }
    plan.txs.push(Unsigned::SetCode {
        to: payer.address,
        data: Vec::new(),
        gas: DELEGATE_GAS,
        delegate_to: exec,
    });
    gas_total += DELEGATE_GAS;
    what.push("Delegating the wallet to the BatchExecutor".to_string());
    let max_cost = U256::from(gas_total).saturating_mul(fee);
    let balance = ch.balance(payer.address)?;
    if balance < max_cost {
        return Err(stop(
            "preflight_failed",
            format!(
                "setting up 7702 batching can cost {} ETH; \"{}\" has {} ETH",
                fmt_eth(max_cost),
                payer.name,
                fmt_eth(balance)
            ),
        ));
    }
    let mut card = card(net, payer, balance, max_cost, notes);
    card.separate_note = Some(
        "skip this setup and send each payment as its own transaction (more gas, no delegation)"
            .into(),
    );
    let (raws, answer) = pay::approve_full(c, (re, &ctx.store_path), payer, card, |key, ans| {
        if ans.separate {
            return Ok(Vec::new());
        }
        plan.sign_all(key, net.chain_id)
    })?;
    if answer.separate {
        return Ok(None);
    }
    let mut history = storage::Writer::open(&ctx.db_path)?;
    let record = serde_json::json!({ "approver": c.peer });
    send_all(
        c,
        ctx,
        re,
        (&mut history, store),
        payer,
        &raws,
        &what,
        &record,
    )?;
    if ch.code(payer.address)? != abi::delegation_code(exec) {
        return Err(stop(
            "unknown_outcome",
            "the delegation was sent but the wallet doesn't run the BatchExecutor yet; try again shortly",
        ));
    }
    Ok(Some(payer.address))
}
