//! policy-engine-daemon-features. The `wallet` intent (D105): add a wallet from a Foundry
//! keystore the user picks in the client, or create a new one in the daemon.
//!
//! The request carries only the action and the name. The keystore file comes from the
//! client's own picker (`Prompt::KeystoreFile`), never from the model, and the passwords from
//! the user's keystrokes. A created key exists in plain only inside `sign::new_keystore`,
//! which encrypts it before it returns; no seed phrase is ever shown or stored.

use engine_proto::{Answer, ConfigLine, Prompt};
use serde_json::json;
use zeroize::Zeroizing;

use super::conn::{Conn, Outcome, stop};
use super::{Ctx, add_payer, install_payer, new_wallet_name, policy_password, sign};
use crate::store::Store;

/// The shortest keystore password for a created wallet. It is the only lock on the key at
/// rest besides the engine user's file permissions, so it is longer than the policy password.
pub const MIN_KEYSTORE_PASSWORD: usize = 8;

pub fn intent(c: &mut Conn, ctx: &Ctx, re: &str, action: &str, name: &str) -> Outcome {
    let mut store = Store::open(&ctx.store_path)?;
    let name = new_wallet_name(&store, name)?;
    let text = match action {
        "add" => format!(
            "Add the wallet \"{name}\" from a Foundry keystore file you pick next; its own password proves which address it holds"
        ),
        "create" => format!(
            "Create a new wallet \"{name}\": the engine makes a new key and keeps it only in its own keystore, encrypted with a password you choose. No seed phrase is shown, so the wallet can't be recovered if the engine's files are lost"
        ),
        other => {
            return Err(stop(
                "bad_request",
                format!("unknown wallet action {other:?}"),
            ));
        }
    };
    let lines = vec![ConfigLine {
        text,
        needs_password: true,
    }];
    if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
        return Err(stop("declined", "the user declined the change"));
    }
    // Adding a wallet writes to the engine's disk and store (BUG-09).
    let reason = if action == "add" {
        "add a wallet"
    } else {
        "create a wallet"
    };
    policy_password(c, re, &mut store, reason, vec![name.clone()])?;
    let (payer, created) = if action == "add" {
        let keystore = match c.ask(
            re,
            Prompt::KeystoreFile {
                wallet: name.clone(),
            },
        )? {
            Answer::Keystore { keystore } => keystore,
            _ => return Err(stop("declined", "no keystore file was picked")),
        };
        (add_payer(c, re, &mut store, &name, &keystore)?, false)
    } else {
        let secret = match c.ask(
            re,
            Prompt::NewKeystorePassword {
                wallet: name.clone(),
            },
        )? {
            Answer::Secret { secret } => Zeroizing::new(secret),
            _ => return Err(stop("declined", "no keystore password was chosen")),
        };
        if secret.chars().count() < MIN_KEYSTORE_PASSWORD {
            return Err(stop(
                "weak_password",
                format!("a keystore password has at least {MIN_KEYSTORE_PASSWORD} characters"),
            ));
        }
        let (bytes, address) = sign::new_keystore(&secret)?;
        (install_payer(&mut store, &name, &bytes, address)?, true)
    };
    store.save()?;
    Ok((
        if created {
            format!("wallet \"{}\" created at {}", payer.name, payer.address)
        } else {
            format!("wallet \"{}\" added", payer.name)
        },
        json!({"name": payer.name, "address": payer.address, "created": created}),
    ))
}
