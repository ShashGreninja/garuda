//! policy-engine-daemon-features. The `wallet` intent (D105): add a wallet from a Foundry
//! keystore the user picks in the client.
//!
//! The request carries only the action and the name. The keystore file comes from the
//! client's own picker (`Prompt::KeystoreFile`), never from the model, and its password from
//! the user's keystrokes. The engine never creates a user's wallet: a key it made would have
//! no seed phrase and no copy outside the engine.

use engine_proto::{Answer, ConfigLine, Prompt};
use serde_json::json;

use super::conn::{Conn, Outcome, stop};
use super::{Ctx, add_payer, new_wallet_name, policy_password};
use crate::store::Store;

pub fn intent(c: &mut Conn, ctx: &Ctx, re: &str, action: &str, name: &str) -> Outcome {
    match action {
        "add" => add(c, ctx, re, name),
        "lock" => lock(c, ctx, re, name),
        "unlock" => unlock(c, ctx, re, name),
        "move_out" => super::moveout::move_out(c, ctx, re, name),
        "add_ledger" => super::ledger::add(c, ctx, re, name),
        _ => Err(stop(
            "bad_request",
            format!("unknown wallet action {action:?}"),
        )),
    }
}

/// Locks a wallet (D226): nothing is signed for it, scheduled payments included, until the
/// policy password unlocks it. Locking needs no password, so it is quick when it matters,
/// and it can only make things safer.
fn lock(c: &mut Conn, ctx: &Ctx, re: &str, name: &str) -> Outcome {
    let mut store = Store::open(&ctx.store_path)?;
    let payer = known(&store, name)?;
    if payer.locked {
        return Ok((
            format!("wallet \"{name}\" is already locked"),
            json!({"name": name, "locked": true}),
        ));
    }
    let lines = vec![ConfigLine {
        text: format!(
            "Lock \"{name}\" ({:#x}): nothing is signed for it, scheduled payments included, until the policy password unlocks it. You can still move everything out of it to another of your wallets.",
            payer.address
        ),
        needs_password: false,
    }];
    if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
        return Err(stop("declined", "the user declined the change"));
    }
    set_locked(&mut store, name, true)?;
    store.save()?;
    Ok((
        format!("wallet \"{name}\" locked"),
        json!({"name": name, "locked": true}),
    ))
}

/// Unlocks a wallet: the policy password, as for any loosening change.
fn unlock(c: &mut Conn, ctx: &Ctx, re: &str, name: &str) -> Outcome {
    let mut store = Store::open(&ctx.store_path)?;
    let payer = known(&store, name)?;
    if !payer.locked {
        return Ok((
            format!("wallet \"{name}\" isn't locked"),
            json!({"name": name, "locked": false}),
        ));
    }
    let lines = vec![ConfigLine {
        text: format!(
            "Unlock \"{name}\" ({:#x}): it can sign again",
            payer.address
        ),
        needs_password: true,
    }];
    if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
        return Err(stop("declined", "the user declined the change"));
    }
    policy_password(c, re, &mut store, "unlock a wallet", vec![name.to_string()])?;
    set_locked(&mut store, name, false)?;
    store.save()?;
    Ok((
        format!("wallet \"{name}\" unlocked"),
        json!({"name": name, "locked": false}),
    ))
}

fn known(store: &Store, name: &str) -> Result<crate::store::Payer, super::conn::Stop> {
    store
        .data
        .payer(name)
        .cloned()
        .ok_or_else(|| stop("unknown_payer", format!("no wallet called \"{name}\"")))
}

fn set_locked(store: &mut Store, name: &str, locked: bool) -> Result<(), super::conn::Stop> {
    let p = store
        .data
        .payers
        .iter_mut()
        .find(|p| p.name == name)
        .ok_or_else(|| stop("unknown_payer", format!("no wallet called \"{name}\"")))?;
    p.locked = locked;
    Ok(())
}

fn add(c: &mut Conn, ctx: &Ctx, re: &str, name: &str) -> Outcome {
    let mut store = Store::open(&ctx.store_path)?;
    let name = new_wallet_name(&store, name)?;
    let lines = vec![ConfigLine {
        text: format!(
            "Add the wallet \"{name}\" from a Foundry keystore file you pick next; its own password proves which address it holds"
        ),
        needs_password: true,
    }];
    if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
        return Err(stop("declined", "the user declined the change"));
    }
    // Adding a wallet writes to the engine's disk and store (BUG-09).
    policy_password(c, re, &mut store, "add a wallet", vec![name.clone()])?;
    let keystore = match c.ask(
        re,
        Prompt::KeystoreFile {
            wallet: name.clone(),
        },
    )? {
        Answer::Keystore { keystore } => keystore,
        _ => return Err(stop("declined", "no keystore file was picked")),
    };
    let payer = add_payer(c, re, &mut store, &name, &keystore)?;
    store.save()?;
    Ok((
        format!("wallet \"{}\" added", payer.name),
        json!({"name": payer.name, "address": payer.address}),
    ))
}
