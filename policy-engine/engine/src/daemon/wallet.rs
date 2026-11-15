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
    if action != "add" {
        return Err(stop(
            "bad_request",
            format!("unknown wallet action {action:?}"),
        ));
    }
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
