//! `wallet add-wallet NAME KEYSTORE`: the `wallet` intent's add (D105) without the TUI, so
//! Garuda can register the owner's keystore during the install (D229). The engine asks exactly
//! as it does for `add wallet NAME PATH` in the TUI: a confirm, the policy password, the keystore
//! file (sent still encrypted) and its password. Passwords are read hidden from the terminal,
//! go only to the engine and are wiped after sending.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;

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

/// Adds `name` with `keystore`, answering each prompt through `ask`; the address on success.
pub fn drive(
    stream: UnixStream,
    name: &str,
    keystore: &Value,
    reuse_existing: bool,
    ask: &mut dyn FnMut(&Prompt) -> Result<Answer>,
) -> Result<Registration> {
    let mut out = stream.try_clone()?;
    let mut send = |m: &ToEngine| out.write_all(&engine_proto::line(m));
    send(&ToEngine::Hello {
        id: "hello".into(),
        version: engine_proto::VERSION,
    })?;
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
                if !reuse_existing || code != "exists" {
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
            }) if reuse_existing && re == LOOKUP => {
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
                if let (Some(registered), Some(local)) = (existing, keystore["address"].as_str())
                    && let Some(hex) = registered.strip_prefix("0x")
                    && hex.len() == 40
                    && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && hex.eq_ignore_ascii_case(local.strip_prefix("0x").unwrap_or(local))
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
        let result = drive(client, "savings", &keystore, false, &mut ask).unwrap();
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
        let err = drive(client, "savings", &json!({}), false, &mut |_| {
            Ok(Answer::Cancel)
        })
        .unwrap_err();
        assert!(err.to_string().contains("exists"), "{err}");
    }

    // tier: unit
    // regression: policy-engine D248
    #[test]
    fn rerun_reuses_only_a_registrations_matching_address() {
        const ADDRESS: &str = "0x1111111111111111111111111111111111111111";
        for (local, matches) in [
            ("1111111111111111111111111111111111111111", true),
            ("2222222222222222222222222222222222222222", false),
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
            let result = drive(
                client,
                "Savings",
                &json!({"address": local}),
                true,
                &mut |_| {
                    panic!("an existing registration should not prompt for passwords");
                },
            );
            fake.join().unwrap();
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
