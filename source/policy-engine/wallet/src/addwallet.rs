//! `wallet add-wallet NAME KEYSTORE`: the `wallet` intent's add (D105) without the TUI, so
//! Garuda can register the owner's keystore during the install (D229). The engine asks exactly
//! as it does for `add wallet NAME PATH` in the TUI: a confirm, the policy password, the keystore
//! file (sent still encrypted) and its password. Passwords are read hidden from the terminal,
//! go only to the engine and are wiped after sending.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use engine_proto::{Answer, FromEngine, Prompt, Query, ToEngine};
use serde_json::{Value, json};
use zeroize::Zeroize;

const SUBMIT: &str = "add-wallet";
const LOOKUP: &str = "existing-wallet";

#[derive(Debug)]
pub enum Registration {
    Added(String),
    Existing(String),
}

/// `false` means the selected file decrypts to a different address from the registered name.
pub fn ensure_registered(mut stream: UnixStream, name: &str, path: &str) -> Result<bool> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    stream.write_all(&engine_proto::line(&ToEngine::Hello {
        id: "garuda-hello".into(),
        version: engine_proto::VERSION,
    }))?;
    stream.write_all(&engine_proto::line(&ToEngine::Query {
        id: "garuda-directory".into(),
        query: Query::Directory,
    }))?;
    let mut directory = None;
    for line in BufReader::new(&stream).lines() {
        if let FromEngine::Done {
            re,
            ok,
            message,
            data,
            ..
        } = serde_json::from_str(&line?)?
            && re == "garuda-directory"
        {
            anyhow::ensure!(ok, "could not check registered wallets: {message}");
            directory = Some(data);
            break;
        }
    }
    stream.set_read_timeout(None)?;
    let directory = directory.context("policy engine did not return registered wallets")?;
    let payers = directory["payers"]
        .as_array()
        .context("invalid wallet directory")?;
    if let Some(wallet) = payers.iter().find(|w| {
        w["name"]
            .as_str()
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
    }) {
        eprintln!(
            "Wallet {name} is already registered. Enter the selected Foundry keystore password to confirm it is the same wallet."
        );
        let output = std::process::Command::new("/opt/garuda/foundry/cast")
            .args(["wallet", "address", "--keystore", path])
            .stdin(std::process::Stdio::inherit())
            .stderr(std::process::Stdio::inherit())
            .output()
            .context("check the Foundry keystore address")?;
        let address = std::str::from_utf8(&output.stdout)?.trim();
        anyhow::ensure!(
            output.status.success() && !address.is_empty(),
            "could not unlock the selected keystore"
        );
        let registered = wallet["address"]
            .as_str()
            .context("registered wallet has no address")?;
        return Ok(registered.eq_ignore_ascii_case(address));
    }
    let keystore = crate::read_keystore(path)?;
    submit(stream, name, &keystore, None, &mut ask_terminal)?;
    Ok(true)
}

/// Adds `name` with `keystore`, answering each prompt through `ask`; returns the address and whether a registration was added.
pub fn drive(
    stream: UnixStream,
    name: &str,
    keystore: &Value,
    derive_existing_address: Option<&mut dyn FnMut() -> Result<String>>,
    ask: &mut dyn FnMut(&Prompt) -> Result<Answer>,
) -> Result<Registration> {
    let mut out = stream.try_clone()?;
    out.write_all(&engine_proto::line(&ToEngine::Hello {
        id: "hello".into(),
        version: engine_proto::VERSION,
    }))?;
    submit(stream, name, keystore, derive_existing_address, ask)
}

fn submit(
    stream: UnixStream,
    name: &str,
    keystore: &Value,
    mut derive_existing_address: Option<&mut dyn FnMut() -> Result<String>>,
    ask: &mut dyn FnMut(&Prompt) -> Result<Answer>,
) -> Result<Registration> {
    let mut out = stream.try_clone()?;
    let mut send = |m: &ToEngine| out.write_all(&engine_proto::line(m));
    let request =
        json!({"intent": "wallet", "action": "add", "name": name, "requested_at": crate::now()});
    send(&ToEngine::Submit {
        id: SUBMIT.into(),
        request,
        attachments: vec![],
    })?;
    for (n, line) in BufReader::new(stream).lines().enumerate() {
        match serde_json::from_str::<FromEngine>(&line?) {
            Ok(FromEngine::Prompt { id, re, prompt, .. }) if re == SUBMIT => {
                let mut answer = match &prompt {
                    // The file comes from the client, never from the request (D105).
                    Prompt::KeystoreFile { .. } => Answer::Keystore {
                        keystore: keystore.clone(),
                    },
                    p => ask(p)?,
                };
                let sent = send(&ToEngine::Answer {
                    id: format!("answer-{n}"),
                    re: id,
                    answer: answer.clone(),
                });
                if let Answer::Secret { secret } = &mut answer {
                    secret.zeroize();
                }
                sent?;
            }
            Ok(FromEngine::Done {
                re,
                ok,
                code,
                message,
                data,
            }) if re == SUBMIT => {
                if ok {
                    return Ok(Registration::Added(
                        data["address"].as_str().unwrap_or_default().to_string(),
                    ));
                }
                if derive_existing_address.is_none() || code != "exists" {
                    bail!("the engine didn't add {name}: {message} ({code})");
                }
                send(&ToEngine::Query {
                    id: LOOKUP.into(),
                    query: Query::Directory,
                })?;
            }
            Ok(FromEngine::Done {
                re,
                ok,
                message,
                data,
                ..
            }) if derive_existing_address.is_some() && re == LOOKUP => {
                if !ok {
                    bail!("couldn't verify the already registered wallet {name}: {message}");
                }
                let existing = data["payers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|wallet| {
                        wallet["name"]
                            .as_str()
                            .is_some_and(|registered| registered.eq_ignore_ascii_case(name))
                    })
                    .and_then(|wallet| wallet["address"].as_str());
                let registered = existing
                    .filter(|address| address_hex(address).is_some())
                    .with_context(|| format!("the engine did not return an address for {name}"))?;
                let local = match keystore["address"].as_str().and_then(address_hex) {
                    Some(address) => address.to_owned(),
                    None => {
                        let derive = derive_existing_address
                            .take()
                            .context("verifying an existing wallet requires an address check")?;
                        derive()?
                    }
                };
                if let (Some(expected), Some(actual)) =
                    (address_hex(registered), address_hex(&local))
                    && expected.eq_ignore_ascii_case(actual)
                {
                    return Ok(Registration::Existing(registered.into()));
                }
                bail!(
                    "the selected keystore's address could not be matched to the already registered wallet {name}"
                );
            }
            _ => {}
        }
    }
    bail!("the policy engine closed the connection")
}

fn address_hex(address: &str) -> Option<&str> {
    let hex = address
        .strip_prefix("0x")
        .or_else(|| address.strip_prefix("0X"))
        .unwrap_or(address);
    (hex.len() == 40 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(hex)
}

/// Reuse Cast's hidden keystore prompt. Only the public address is returned to the wallet.
pub fn derive_address(path: &Path, name: &str) -> Result<String> {
    eprintln!("Verify the selected keystore for {name} with its keystore password.");
    let output = Command::new("/usr/local/bin/cast")
        .args(["wallet", "address", "--keystore"])
        .arg(path)
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output()
        .context("running Garuda's installed cast to verify the keystore")?;
    if !output.status.success() {
        bail!("cast could not verify the selected keystore for {name}");
    }
    let address = std::str::from_utf8(&output.stdout)?.trim();
    if address_hex(address).is_none() {
        bail!("cast did not return a public address for {name}");
    }
    Ok(address.to_owned())
}

/// The terminal's answer to one prompt.
pub fn ask_terminal(p: &Prompt) -> Result<Answer> {
    let hidden = |label: String| -> Result<Answer> {
        let secret = dialoguer::Password::new()
            .with_prompt(label)
            .interact()
            .context("reading a password")?;
        Ok(Answer::Secret { secret })
    };
    match p {
        Prompt::Confirm { lines } => {
            for l in lines {
                println!("  {}", l.text);
            }
            let yes = dialoguer::Confirm::new()
                .with_prompt("Add this wallet?")
                .default(true)
                .interact()?;
            Ok(if yes { Answer::Yes } else { Answer::No })
        }
        Prompt::Password {
            reason,
            wrong_tries,
            ..
        } => {
            if *wrong_tries > 0 {
                println!("That policy password was wrong.");
            }
            println!("{reason}");
            hidden("Policy password".into())
        }
        Prompt::KeystorePassword {
            wallet,
            wrong_tries,
        } => {
            if *wrong_tries > 0 {
                println!("That keystore password was wrong.");
            }
            hidden(format!("Keystore password for {wallet}"))
        }
        _ => Ok(Answer::Cancel),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_proto::ConfigLine;

    // tier: unit
    // The engine's add-wallet prompts, in order, answered as the TUI would: the keystore goes
    // in unchanged, passwords only as answers, and the address comes back.
    #[test]
    fn add_wallet_answers_the_engines_prompts_in_order() {
        let (client, engine) = UnixStream::pair().unwrap();
        let keystore = json!({"version": 3, "address": "70997970c51812dc3a010c7d01b50e0d17dc79c8"});
        let fake = std::thread::spawn(move || {
            let mut out = engine.try_clone().unwrap();
            let mut lines = BufReader::new(engine).lines();
            let mut next =
                || serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap();
            assert_eq!(next()["type"], "hello");
            let submit = next();
            assert_eq!(submit["request"]["intent"], "wallet");
            assert_eq!(submit["request"]["name"], "savings");
            let mut seen = vec![];
            for (i, prompt) in [
                Prompt::Confirm {
                    lines: vec![ConfigLine {
                        text: "Add wallet savings".into(),
                        needs_password: true,
                    }],
                },
                Prompt::Password {
                    reason: "adding a wallet".into(),
                    details: vec![],
                    wrong_tries: 0,
                    summary: None,
                },
                Prompt::KeystoreFile {
                    wallet: "savings".into(),
                },
                Prompt::KeystorePassword {
                    wallet: "savings".into(),
                    wrong_tries: 0,
                },
            ]
            .into_iter()
            .enumerate()
            {
                let msg = FromEngine::Prompt {
                    id: format!("p{i}"),
                    re: SUBMIT.into(),
                    prompt,
                    origin: None,
                };
                out.write_all(&engine_proto::line(&msg)).unwrap();
                let a = next();
                assert_eq!(a["re"], format!("p{i}"));
                seen.push(a["answer"].clone());
            }
            let done = FromEngine::Done {
                re: SUBMIT.into(),
                ok: true,
                code: "ok".into(),
                message: String::new(),
                data: json!({"name": "savings", "address": "0x7099"}),
            };
            out.write_all(&engine_proto::line(&done)).unwrap();
            seen
        });
        let mut ask = |p: &Prompt| {
            Ok(match p {
                Prompt::Confirm { .. } => Answer::Yes,
                Prompt::Password { .. } => Answer::Secret {
                    secret: "policy-pass".into(),
                },
                _ => Answer::Secret {
                    secret: "keystore-pass".into(),
                },
            })
        };
        let result = drive(client, "savings", &keystore, None, &mut ask).unwrap();
        assert!(matches!(result, Registration::Added(address) if address == "0x7099"));
        let seen = fake.join().unwrap();
        assert_eq!(seen[0], json!({"kind": "yes"}));
        assert_eq!(seen[1], json!({"kind": "secret", "secret": "policy-pass"}));
        assert_eq!(seen[2], json!({"kind": "keystore", "keystore": keystore}));
        assert_eq!(
            seen[3],
            json!({"kind": "secret", "secret": "keystore-pass"})
        );
    }

    // tier: unit
    #[test]
    fn a_refusal_is_an_error_with_the_engines_code() {
        let (client, engine) = UnixStream::pair().unwrap();
        std::thread::spawn(move || {
            let mut out = engine.try_clone().unwrap();
            let mut lines = BufReader::new(engine).lines();
            lines.next();
            lines.next();
            let done = FromEngine::Done {
                re: SUBMIT.into(),
                ok: false,
                code: "exists".into(),
                message: "savings is already a wallet".into(),
                data: Value::Null,
            };
            out.write_all(&engine_proto::line(&done)).unwrap();
        });
        let err = drive(client, "savings", &json!({}), None, &mut |_| {
            Ok(Answer::Cancel)
        })
        .unwrap_err();
        assert!(err.to_string().contains("exists"), "{err}");
    }

    // tier: unit
    // regression: policy-engine D254, policy-engine D261
    #[test]
    fn rerun_reuses_only_a_registration_with_a_matching_address() {
        const ADDRESS: &str = "0x1111111111111111111111111111111111111111";
        const OTHER: &str = "0x2222222222222222222222222222222222222222";
        for (local, derived, matches) in [
            (Some(&ADDRESS[2..]), None, true),
            (Some(&OTHER[2..]), None, false),
            (None, Some(ADDRESS), true),
            (None, Some(OTHER), false),
            (Some("invalid"), Some(ADDRESS), true),
        ] {
            let (client, engine) = UnixStream::pair().unwrap();
            let fake = std::thread::spawn(move || {
                let mut out = engine.try_clone().unwrap();
                let mut lines = BufReader::new(engine).lines();
                let mut next =
                    || serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap();
                assert_eq!(next()["type"], "hello");
                assert_eq!(next()["id"], SUBMIT);
                let done = FromEngine::Done {
                    re: SUBMIT.into(),
                    ok: false,
                    code: "exists".into(),
                    message: "savings is already a wallet".into(),
                    data: Value::Null,
                };
                out.write_all(&engine_proto::line(&done)).unwrap();
                let query = next();
                assert_eq!(query["type"], "query");
                assert_eq!(query["id"], LOOKUP);
                assert_eq!(query["query"]["what"], "directory");
                let done = FromEngine::Done {
                    re: LOOKUP.into(),
                    ok: true,
                    code: "ok".into(),
                    message: String::new(),
                    data: json!({"payers": [{"name": "savings", "address": ADDRESS}]}),
                };
                out.write_all(&engine_proto::line(&done)).unwrap();
            });
            let mut derived = derived;
            let result = drive(
                client,
                "Savings",
                &json!({"address": local}),
                Some(&mut || {
                    Ok(derived
                        .take()
                        .expect("unexpected cast address check")
                        .into())
                }),
                &mut |_| {
                    panic!("an existing registration should not prompt for passwords");
                },
            );
            fake.join().unwrap();
            assert!(derived.is_none(), "missing cast address check");
            if matches {
                assert!(
                    matches!(result.unwrap(), Registration::Existing(address) if address == ADDRESS)
                );
            } else {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("could not be matched")
                );
            }
        }
    }
}
