//! tier: integration
//! blocks: PE-DAEMON, PE-POLICY, PE-SIGN, PE-SEND, PE-BATCH, PE-HIST, PE-RESOLVE
//!
//! f03_engine_refactor. The daemon end to end on `anvil`, driven over its socket the way the
//! wallet drives it: set the policy password, add a wallet from a keystore, allow reads,
//! propose a payee, pay (the keystore password approves), go over a cap, decline; tags, log
//! and tx queries; a payment whose receipt came late settled by reconcile; clear pending.
//!
//! One test runs the scenarios in order: they share a chain, a store and `HOME`, which cargo
//! keeps to this process (each integration test file is its own binary).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::time::{Duration, Instant};

use alloy_primitives::{Address, U256};
use engine_proto::{
    Answer, Attachment, FromEngine, LogFormat, Prompt, Query, Step, TagEdit, ToEngine,
};
use policy_engine::daemon;
use policy_engine::types::Network;
use serde_json::{Value, json};

const KEYSTORE_PASSWORD: &str = "keystore-pass-1";
const POLICY_PASSWORD: &str = "policy-pass-1";
const VINAY: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";

struct Anvil(Child);

impl Drop for Anvil {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn cast(args: &[&str]) -> String {
    let out = Command::new("cast")
        .args(args)
        .output()
        .expect("running cast");
    assert!(
        out.status.success(),
        "cast {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn start_anvil() -> (Anvil, String) {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let child = Command::new("anvil")
        .args(["--port", &port.to_string(), "--silent"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("starting anvil. Is Foundry installed and on PATH?");
    let url = format!("http://127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !Command::new("cast")
        .args(["chain-id", "--rpc-url", &url])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        assert!(Instant::now() < deadline, "anvil did not start");
        std::thread::sleep(Duration::from_millis(100));
    }
    (Anvil(child), url)
}

fn balance(url: &str, who: &str) -> U256 {
    U256::from_str(&cast(&["balance", who, "--rpc-url", url])).unwrap()
}

/// A client on the socket, like the wallet.
struct Client {
    r: BufReader<UnixStream>,
    w: UnixStream,
    n: u32,
    /// Answers the "how to send" popup (D123) on its own: the saved default, else the last
    /// request's `method`, else B. Off where a test looks at the popup itself.
    auto_mode: bool,
    method: Option<String>,
}

impl Client {
    fn connect(path: &Path) -> Client {
        let deadline = Instant::now() + Duration::from_secs(10);
        let s = loop {
            match UnixStream::connect(path) {
                Ok(s) => break s,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Err(e) => panic!("connecting to the daemon: {e}"),
            }
        };
        s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        Client {
            r: BufReader::new(s.try_clone().unwrap()),
            w: s,
            n: 0,
            auto_mode: true,
            method: None,
        }
    }

    fn id(&mut self) -> String {
        self.n += 1;
        format!("c{}", self.n)
    }

    fn send(&mut self, m: &ToEngine) {
        self.w.write_all(&engine_proto::line(m)).unwrap();
    }

    fn recv(&mut self) -> FromEngine {
        loop {
            let mut line = String::new();
            self.r.read_line(&mut line).unwrap();
            let m: FromEngine =
                serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
            // Only the "how to send" prompts: a pick of mandates or of a stuck payment (D135)
            // is the test's to answer.
            if let FromEngine::Prompt {
                prompt: Prompt::Mode { options, saved, .. },
                ..
            } = &m
                && self.auto_mode
                && options
                    .iter()
                    .any(|o| matches!(o.code.as_str(), "B" | "7702"))
            {
                let recurring = options.iter().any(|o| o.code == "7702");
                let choice = saved.clone().unwrap_or_else(|| match &self.method {
                    Some(m) if recurring => m.clone(),
                    _ if recurring => "7702".into(),
                    _ => "B".into(),
                });
                let remember = false;
                self.answer_only(&m, Answer::Choice { choice, remember });
                continue;
            }
            return m;
        }
    }

    fn submit(&mut self, request: Value) -> FromEngine {
        self.submit_tagged(request, &[])
    }

    fn submit_tagged(&mut self, request: Value, tags: &[&str]) -> FromEngine {
        self.submit_with(request, tags, vec![])
    }

    fn submit_with(
        &mut self,
        request: Value,
        tags: &[&str],
        attachments: Vec<Attachment>,
    ) -> FromEngine {
        let id = self.id();
        self.method = request["method"].as_str().map(String::from);
        let request = stamp(request, tags);
        self.send(&ToEngine::Submit {
            id,
            request,
            attachments,
        });
        self.recv()
    }

    fn sequence(&mut self, mut steps: Vec<Step>) -> FromEngine {
        for s in &mut steps {
            s.request = stamp(s.request.take(), &[]);
        }
        let id = self.id();
        self.send(&ToEngine::Sequence { id, steps });
        self.recv()
    }

    /// A `settings` request (D135: the `admin` ops are intents now).
    fn settings(&mut self, action: &str) -> FromEngine {
        self.submit(json!({"intent": "settings", "action": action}))
    }

    /// `tx_control` `clear_pending`.
    fn clear_pending(&mut self) -> FromEngine {
        self.submit(json!({"intent": "tx_control", "action": "clear_pending"}))
    }

    /// A `mandate` request for `savings`.
    fn mandate(&mut self, action: &str, refs: &[&str]) -> FromEngine {
        self.submit(
            json!({"intent": "mandate", "payer": "savings", "action": action, "mandates": refs}),
        )
    }

    fn query(&mut self, query: Query) -> FromEngine {
        let id = self.id();
        self.send(&ToEngine::Query { id, query });
        self.recv()
    }

    /// Answers the prompt `p` and returns what comes next.
    fn answer(&mut self, p: &FromEngine, answer: Answer) -> FromEngine {
        self.answer_only(p, answer);
        self.recv()
    }

    /// Answers the prompt `p` without waiting for what comes next.
    fn answer_only(&mut self, p: &FromEngine, answer: Answer) {
        let FromEngine::Prompt { id: re, .. } = p else {
            panic!("expected a prompt, got {p:?}");
        };
        let id = self.id();
        self.send(&ToEngine::Answer {
            id,
            re: re.clone(),
            answer,
        });
    }
}

/// Sets `requested_at` to now (unless the test set it) and, for a pay, suggests the first
/// tag for every payee.
fn stamp(mut request: Value, tags: &[&str]) -> Value {
    if let Some(o) = request.as_object_mut() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        o.entry("requested_at").or_insert(json!(now));
        if let (Some(t), Some(n)) = (tags.first(), o.get("payees").and_then(|p| p.as_array())) {
            let tags = vec![json!(t); n.len()];
            o.insert("tags".into(), json!(tags));
        }
    }
    request
}

fn secret(s: &str) -> Answer {
    Answer::Secret { secret: s.into() }
}

fn prompt(m: &FromEngine) -> &Prompt {
    match m {
        FromEngine::Prompt { prompt, .. } => prompt,
        other => panic!("expected a prompt, got {other:?}"),
    }
}

/// `(ok, code, data)` of a `done`.
fn done(m: FromEngine) -> (bool, String, Value) {
    match m {
        FromEngine::Done { ok, code, data, .. } => (ok, code, data),
        other => panic!("expected done, got {other:?}"),
    }
}

fn log(month: Option<&str>) -> Query {
    Query::Log {
        since: None,
        until: None,
        month: month.map(str::to_string),
        tags: vec![],
        payee: None,
        status: None,
        limit: 0,
        format: LogFormat::Rows,
        direction: None,
    }
}

/// Active tag names.
fn tag_names(c: &mut Client) -> Vec<String> {
    done(c.query(Query::Tags))
        .2
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["isActive"] == true)
        .map(|t| t["tagId"].as_str().unwrap().to_string())
        .collect()
}

fn ledger(home: &Path) -> Vec<Value> {
    let store: Value =
        serde_json::from_slice(&std::fs::read(home.join("state/store.json")).unwrap()).unwrap();
    store["ledger"].as_array().unwrap().clone()
}

/// A reserved payment in both ledgers with no hash, as a run that died before broadcast
/// leaves it. Written while the daemon is idle, through the engine's own API.
fn stuck_payment(home: &Path) {
    use policy_engine::{storage, store};
    let mut history = storage::Writer::open(&home.join("state/history.db")).unwrap();
    let vinay = Address::from_str(VINAY).unwrap();
    let wei = U256::from(1_000_000_000_000_000u64);
    let row = history
        .reserve(&storage::NewTx {
            run_id: "stuck",
            input_filename: None,
            input_filetype: None,
            chain_id: 31337,
            network_name: "anvil",
            payer_wallet_name: "savings",
            payer_address: Address::ZERO,
            payee_address: vinay,
            payee_name: Some("vinay"),
            payee_name_source: None,
            counterparty_type: None,
            memo: None,
            amount_wei: wei,
            amount_gwei: Some(1_000_000),
            occurred_at: store::now(),
            overridden: false,
            breaches: &[],
            tx_cap_wei: None,
            weekly_cap_wei: None,
            week_total_before_wei: U256::ZERO,
            policy_version: storage::POLICY_VERSION,
            approver: None,
            tags: &[storage::DEFAULT_TAG.to_string()],
            token: None,
        })
        .unwrap();
    let mut s = store::Store::open(&home.join("state/store.json")).unwrap();
    let id = s.data.ledger.iter().map(|e| e.id).max().unwrap() + 1;
    s.data.ledger.push(store::LedgerEntry {
        payer: None,
        id,
        chain_id: 31337,
        payee: vinay,
        wei,
        timestamp: store::now(),
        status: store::Status::Pending,
        tx_hash: None,
        overridden: false,
        request: None,
        history_id: Some(row),
        asset: None,
    });
    s.save().unwrap();
}

fn pay(amount: &str) -> Value {
    json!({"intent": "pay", "payer": "savings", "payees": ["vinay"], "amounts": [amount]})
}

// regression: D90 BUG-04 BUG-06 BUG-10 BUG-12, D107 BUG-03 BUG-04, I42
#[test]
fn daemon_end_to_end() {
    let home = TempDir(std::env::temp_dir().join(format!("pe-daemon-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&home.0);
    std::fs::create_dir_all(&home.0).unwrap();
    // SAFETY: the only test in this binary; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("HOME", &home.0) };
    let (_anvil, url) = start_anvil();

    // The user's own keystore, outside the engine's folder.
    let mine = home.0.join("mine");
    std::fs::create_dir_all(&mine).unwrap();
    let printed = cast(&[
        "wallet",
        "new",
        mine.to_str().unwrap(),
        "--unsafe-password",
        KEYSTORE_PASSWORD,
    ]);
    let payer = printed
        .split_whitespace()
        .find_map(|w| Address::from_str(w).ok())
        .expect("cast printed the address");
    cast(&[
        "rpc",
        "anvil_setBalance",
        &payer.to_string(),
        "0xde0b6b3a7640000",
        "--rpc-url",
        &url,
    ]);
    let keystore: Value = serde_json::from_slice(
        &std::fs::read(
            std::fs::read_dir(&mine)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path(),
        )
        .unwrap(),
    )
    .unwrap();

    let socket = home.0.join("run/engine.sock");
    let ctx = daemon::Ctx {
        net: Network {
            name: "anvil",
            chain_id: 31337,
            rpc_url: url.clone(),
        },
        store_path: home.0.join("state/store.json"),
        db_path: home.0.join("state/history.db"),
        busy: Default::default(),
    };
    {
        let socket = socket.clone();
        std::thread::spawn(move || daemon::run(&socket, ctx).unwrap());
    }
    let mut c = Client::connect(&socket);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777,
        0o660
    );

    // hello
    let id = c.id();
    c.send(&ToEngine::Hello {
        id,
        version: engine_proto::VERSION,
    });
    assert!(
        matches!(c.recv(), FromEngine::Ready { password_set: false, ref payers, .. } if payers.is_empty())
    );

    assert!(done(c.query(Query::Caps)).0);
    let off = c.settings("deny_reads");
    assert!(done(c.answer(&off, Answer::Yes)).0);

    // No client can choose the first policy password, or do what needs one before it is
    // set: the first to ask would own it (BUG-12). It is set outside the socket.
    for action in ["change_password", "allow_reads"] {
        assert_eq!(done(c.settings(action)).1, "no_password");
    }
    // These confirm first, then need the password.
    for req in [
        json!({"intent": "wallet", "action": "add", "name": "savings"}),
        json!({"intent": "preferences", "watchdog": false}),
    ] {
        let p = c.submit(req);
        assert!(matches!(prompt(&p), Prompt::Confirm { .. }), "{p:?}");
        assert_eq!(done(c.answer(&p, Answer::Yes)).1, "no_password");
    }
    // `admin` is gone (D135): an unknown message.
    c.w.write_all(b"{\"type\":\"admin\",\"id\":\"ad\",\"op\":{\"op\":\"pipeline_allow\"}}\n")
        .unwrap();
    assert_eq!(done(c.recv()).1, "bad_message");
    {
        let mut store =
            policy_engine::store::Store::open(&home.0.join("state/store.json")).unwrap();
        // A hash from before the pepper (D104): it still works, and the daemon re-hashes it
        // with the pepper the first time it is typed right.
        use argon2::password_hash::PasswordHasher;
        let legacy = argon2::Argon2::default()
            .hash_password(POLICY_PASSWORD.as_bytes())
            .unwrap()
            .to_string();
        store.data.password_hash = Some(legacy);
        store.save().unwrap();
    }

    // A request id that could forge a log line is refused before anything runs (BUG-06).
    c.send(&ToEngine::Submit {
        id: "c1\npolicy-engine: approved".into(),
        request: json!({"intent": "settings", "action": "deny_reads"}),
        attachments: vec![],
    });
    assert_eq!(done(c.recv()).1, "bad_message");

    // Wrong policy passwords: after three in a row the daemon waits before asking again,
    // across requests (BUG-04). The test clears the wait by hand.
    let p = c.settings("allow_reads");
    let p = c.answer(&p, secret("wrong-1"));
    let p = c.answer(&p, secret("wrong-2"));
    assert_eq!(done(c.answer(&p, secret("wrong-3"))).1, "locked");
    let (_, code, _) = done(c.settings("allow_reads"));
    assert_eq!(code, "locked");
    std::fs::remove_file(home.0.join("state/tries.json")).unwrap();

    // A wallet from a keystore (the `wallet` intent, D105): a confirm, the policy password,
    // the file the client picks, then the keystore's own password proves the address; a
    // wrong one is re-asked.
    let p = c.submit(json!({"intent": "wallet", "action": "add", "name": "savings"}));
    let p = c.answer(&p, Answer::Yes);
    assert!(matches!(prompt(&p), Prompt::Password { .. }));
    let p = c.answer(&p, secret(POLICY_PASSWORD));
    let p = c.answer(&p, Answer::Keystore { keystore });
    let p = c.answer(&p, secret("wrong"));
    assert!(matches!(
        prompt(&p),
        Prompt::KeystorePassword { wrong_tries: 1, .. }
    ));
    let (ok, _, data) = done(c.answer(&p, secret(KEYSTORE_PASSWORD)));
    assert!(ok);
    assert_eq!(data["address"], json!(payer));
    assert!(home.0.join(".foundry/keystores/savings").exists());
    let saved = std::fs::read_to_string(home.0.join("state/store.json")).unwrap();
    assert!(
        saved.contains("pepper1:$argon2id$"),
        "upgraded to a peppered hash"
    );
    assert!(home.0.join("state/pepper").exists());

    // The `wallet` intent (D105): `add` only, the engine never creates a user's wallet.
    let (_, code, _) =
        done(c.submit(json!({"intent": "wallet", "action": "create", "name": "travel"})));
    assert_eq!(code, "bad_request");
    // A taken name is refused before anything is asked.
    let (_, code, _) =
        done(c.submit(json!({"intent": "wallet", "action": "add", "name": "savings"})));
    assert_eq!(code, "exists");
    // Add: the client picks the file (never the model); savings' keystore again is refused
    // once its password shows which address it holds.
    let again: Value =
        serde_json::from_slice(&std::fs::read(home.0.join(".foundry/keystores/savings")).unwrap())
            .unwrap();
    let p = c.submit(json!({"intent": "wallet", "action": "add", "name": "copy"}));
    let p = c.answer(&p, Answer::Yes);
    let p = c.answer(&p, secret(POLICY_PASSWORD));
    assert!(matches!(prompt(&p), Prompt::KeystoreFile { wallet } if wallet == "copy"));
    let p = c.answer(&p, Answer::Keystore { keystore: again });
    assert!(matches!(prompt(&p), Prompt::KeystorePassword { .. }));
    let (_, code, data) = done(c.answer(&p, secret(KEYSTORE_PASSWORD)));
    assert_eq!(code, "exists", "{data}");
    // The model can't hand the engine a file: a path in the request is refused.
    let (_, code, _) = done(c.submit(json!({
        "intent": "wallet", "action": "add", "name": "copy", "keystore": "/etc/passwd"
    })));
    assert_eq!(code, "bad_request");

    // Reads are refused until allowed, and allowing needs the policy password.
    for q in [
        Query::Caps,
        Query::Tags,
        Query::Pending,
        Query::Tx {
            hash: "0x00".into(),
        },
        log(None),
    ] {
        assert_eq!(done(c.query(q)).1, "refused");
    }

    // The access mode (D93) has no op on the socket. Set as the engine user, `setgid` opens
    // reads without `allow reads`; a request that saves the store keeps it; `dev` closes them.
    c.w.write_all(
        b"{\"type\":\"admin\",\"id\":\"am\",\"op\":{\"op\":\"access_mode\",\"mode\":\"setgid\"}}\n",
    )
    .unwrap();
    assert_eq!(done(c.recv()).1, "bad_message");
    assert_eq!(done(c.query(Query::Caps)).1, "refused");
    let set_mode = |mode| {
        let mut store =
            policy_engine::store::Store::open(&home.0.join("state/store.json")).unwrap();
        store.data.access_mode = mode;
        store.save().unwrap();
    };
    set_mode(policy_engine::store::AccessMode::Setgid);
    assert!(done(c.query(Query::Caps)).0);
    let p = c.settings("deny_reads");
    assert!(matches!(prompt(&p), Prompt::Confirm { lines } if !lines[0].needs_password));
    assert!(done(c.answer(&p, Answer::Yes)).0);
    assert!(done(c.query(Query::Tags)).0);
    // `ready` and `status` say reads answer in setgid mode, whatever the stored flag (I42).
    let id = c.id();
    c.send(&ToEngine::Hello {
        id,
        version: engine_proto::VERSION,
    });
    assert!(matches!(
        c.recv(),
        FromEngine::Ready {
            pipeline_reads: true,
            ..
        }
    ));
    let (ok, _, status) = done(c.submit(json!({"intent": "status", "sections": ["settings"]})));
    assert!(ok, "{status}");
    assert_eq!(status["settings"]["pipeline_reads"], json!(true));
    assert_eq!(status["settings"]["access_mode"], json!("setgid"));
    set_mode(policy_engine::store::AccessMode::Dev);
    let id = c.id();
    c.send(&ToEngine::Hello {
        id,
        version: engine_proto::VERSION,
    });
    assert!(matches!(
        c.recv(),
        FromEngine::Ready {
            pipeline_reads: false,
            ..
        }
    ));
    assert_eq!(done(c.query(Query::Caps)).1, "refused");

    let p = c.settings("allow_reads");
    assert!(
        matches!(prompt(&p), Prompt::Password { reason, .. } if reason.contains("allow reads"))
    );
    assert!(done(c.answer(&p, secret(POLICY_PASSWORD))).0);
    // Already on: nothing is asked.
    assert!(done(c.settings("allow_reads")).0);
    // A settings change is never a sequence step; the refusal names it (D135).
    let m = c.sequence(vec![
        Step {
            request: json!({"intent": "settings", "action": "deny_reads"}),
            attachments: vec![],
        },
        Step {
            request: pay("0.01"),
            attachments: vec![],
        },
    ]);
    let FromEngine::Done { code, message, .. } = &m else {
        panic!("{m:?}")
    };
    assert_eq!(code, "bad_request");
    assert!(
        message.contains("deny_reads") && message.contains("on its own"),
        "{message}"
    );
    // `config` was renamed `directory`, with no alias.
    let m = c.submit(json!({"intent": "config", "changes": [{"change": "tag_add", "name": "x"}]}));
    let FromEngine::Done { code, message, .. } = &m else {
        panic!("{m:?}")
    };
    assert_eq!(code, "bad_request");
    assert!(message.contains("unknown intent"), "{message}");
    let (_, _, dir) = done(c.query(Query::Directory));
    assert_eq!(dir["payers"][0]["name"], "savings");

    // A payee proposal changes nothing until approved, then needs the policy password.
    let add = json!({"intent": "directory", "changes": [
        {"change": "payee_add", "name": "vinay", "address": VINAY, "weekly_cap": "0.1", "usdc_weekly_cap": "100", "usdt_weekly_cap": "100"},
        {"change": "tag_add", "name": "rent"},
        {"change": "tag_add", "name": "new1"}
    ]});
    let p = c.submit(add.clone());
    assert!(matches!(prompt(&p), Prompt::Confirm { lines } if lines[0].needs_password));
    assert_eq!(done(c.answer(&p, Answer::No)).1, "declined");
    assert!(
        done(c.query(Query::Directory)).2["payees"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let p = c.submit(add);
    let p = c.answer(&p, Answer::Yes);
    assert!(done(c.answer(&p, secret(POLICY_PASSWORD))).0);

    // A payment: the card, a wrong keystore password, then the right one.
    let before = balance(&url, VINAY);
    let invoice = Attachment {
        filename: "invoice.csv".into(),
        content: b"payee,amount\nvinay,0.01\n".to_vec(),
    };
    let p = c.submit_with(pay("0.01"), &["Rent"], vec![invoice.clone()]);
    let Prompt::Approve {
        card,
        wrong_tries: 0,
    } = prompt(&p)
    else {
        panic!("{p:?}")
    };
    assert_eq!(card.payments[0].payee_name.as_deref(), Some("vinay"));
    assert!(card.payments[0].saved && !card.payments[0].over_cap);
    assert_eq!(card.payments[0].amount_eth, "0.01");
    assert_eq!(card.payer_address, payer.to_string());
    // The pipeline's suggestion is the default; the card offers every tag to switch to.
    let pay0 = &card.payments[0];
    assert_eq!(
        (pay0.tag.as_str(), pay0.tag_source.as_str()),
        ("rent", "suggested")
    );
    assert!(!pay0.tag_is_new && pay0.suggested_tag.is_none());
    assert_eq!(card.tags, ["new1", "rent", "uncategorized"]);
    assert!(card.files[0].starts_with("invoice.csv, 24 bytes, sha256 "));
    // Nothing is stored before approval.
    assert!(!home.0.join("state/attachments").exists());

    // A second client is answered while the first waits at the card.
    let mut other = Client::connect(&socket);
    assert!(done(other.query(Query::Caps)).0);

    let p = c.answer(&p, secret("wrong"));
    assert!(matches!(prompt(&p), Prompt::Approve { wrong_tries: 1, .. }));
    // The user switches the tag on the card and links vinay to it.
    let edit = Answer::Approve {
        secret: KEYSTORE_PASSWORD.into(),
        tags: vec![TagEdit {
            payment: 0,
            tag: "new1".into(),
            link: true,
        }],
        speed: None,
    };
    let (ok, code, data) = done(c.answer(&p, edit));
    assert!(ok, "{code} {data}");
    assert_eq!(data["txs"][0]["status"], "sent");
    assert_eq!(data["txs"][0]["tag"], "new1");
    assert_eq!(data["txs"][0]["tag_source"], "chosen");
    // The payment in a sentence, from a template (no model), with the week's cap left.
    assert_eq!(
        data["txs"][0]["summary"],
        "Sent 0.01 ETH to vinay from savings on anvil, for new1. \
         vinay has 0.09 ETH of the 0.1 ETH weekly cap left."
    );
    // The same facts as fields, for a client's batch table.
    assert_eq!(data["txs"][0]["payee"], "vinay");
    assert_eq!(data["txs"][0]["amount"], "0.01 ETH");
    assert_eq!(
        (&data["payer"], &data["network"]),
        (&json!("savings"), &json!("anvil"))
    );
    let hash = data["txs"][0]["tx_hash"].as_str().unwrap().to_string();
    let (_, _, tx) = done(c.query(Query::Tx { hash: hash.clone() }));
    assert_eq!(tx["transaction"]["tags"], json!(["new1"]));
    assert_eq!(
        tx["transaction"]["summary"],
        "Sent 0.01 ETH to vinay from savings on anvil, for new1."
    );
    // The request is recorded with its timing, and the block's time once mined (D91).
    let (_, _, t) = done(
        c.query(Query::Sql {
            sql:
                "SELECT r.intent, r.code, r.decided_at >= r.received_at, t.block_time IS NOT NULL, \
              t.settled_at IS NOT NULL FROM requests r JOIN transactions t USING (run_id)"
                    .into(),
        }),
    );
    assert_eq!(t["rows"][0], json!(["pay", "ok", 1, 1, 1]), "{t}");
    // What the chain and the engine answered is kept (D103): the receipt, readable on `tx`
    // and raw in `receipts`, and the `done` with the request it ran.
    let lines = tx["receipt"].as_array().expect("receipt lines");
    assert!(
        lines[0].as_str().unwrap().starts_with("Mined in block ")
            && lines[0].as_str().unwrap().ends_with(", succeeded."),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.as_str().unwrap().starts_with("Gas: 21,000 used"))
    );
    assert_eq!(tx["node_errors"], json!([]));
    let (_, _, t) = done(c.query(Query::Sql {
        sql: format!(
            "SELECT count(*) FROM receipts WHERE tx_hash = '{hash}' AND length(raw) > 100"
        ),
    }));
    assert_eq!(t["rows"][0], json!([1]), "{t}");
    let (_, _, responses) = done(c.query(Query::Responses { limit: 1 }));
    assert_eq!(responses[0]["kind"], "submit", "{responses}");
    assert_eq!(responses[0]["code"], "ok");
    assert_eq!(responses[0]["message"], "sent 1 payment(s)");
    let (_, _, t) = done(
        c.query(Query::Sql {
            sql: "SELECT count(*) FROM responses s JOIN requests r \
              ON s.run_ids = '[\"' || r.run_id || '\"]' \
              WHERE r.intent = 'pay' AND s.data LIKE '%tx_hash%'"
                .into(),
        }),
    );
    assert_eq!(t["rows"][0], json!([1]), "{t}");

    // ENS (D106). Anvil has no ENS, and a name is only looked up on Sepolia: an unsaved one
    // is refused here, and so is saving one. A payee saved from a name pays from its kept
    // address on any network, and the card says so.
    let ens_pay = |who: &str| json!({"intent": "pay", "payer": "savings", "payees": [who], "amounts": ["0.001"]});
    let (_, code, _) = done(c.submit(ens_pay("nobody.eth")));
    assert_eq!(code, "unsupported");
    let (_, code, _) = done(c.submit(json!({"intent": "directory", "changes": [
        {"change": "payee_add", "ens": "nobody.eth"}
    ]})));
    assert_eq!(code, "unsupported");
    {
        let mut store =
            policy_engine::store::Store::open(&home.0.join("state/store.json")).unwrap();
        let v = store
            .data
            .payees
            .iter_mut()
            .find(|p| p.name == "vinay")
            .unwrap();
        v.ens = Some("vinay.eth".into());
        store.save().unwrap();
    }
    let p = c.submit(ens_pay("Vinay.eth"));
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("expected a card, got {p:?}")
    };
    assert_eq!(card.payments[0].payee_name.as_deref(), Some("vinay"));
    assert!(card.payments[0].saved, "the saved payee's caps apply");
    assert!(
        card.notes[0].starts_with("vinay.eth is the saved payee \"vinay\"")
            && card.notes[0].contains("isn't looked up again"),
        "{:?}",
        card.notes
    );
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");
    // Stored once by content, readable only by the engine; the socket never gives the path.
    let sha = tx["attachments"][0]["sha256"].as_str().unwrap();
    assert_eq!(
        tx["attachments"],
        json!([{"filename": "invoice.csv", "filetype": "csv", "sha256": sha, "size": 24}])
    );
    let stored = home.0.join("state/attachments").join(sha);
    assert_eq!(std::fs::read(&stored).unwrap(), invoice.content);
    assert_eq!(
        std::fs::metadata(&stored).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // Attachments go with a payment only; a bad name is refused before anything is asked.
    let bad = |filename: &str| Attachment {
        filename: filename.into(),
        content: b"x".to_vec(),
    };
    let tag_add = json!({"intent": "directory", "changes": [{"change": "tag_add", "name": "x"}]});
    assert_eq!(
        done(c.submit_with(tag_add, &[], vec![bad("a.txt")])).1,
        "bad_request"
    );
    assert_eq!(
        done(c.submit_with(pay("0.01"), &[], vec![bad("../etc/passwd")])).1,
        "bad_request"
    );
    assert!(tag_names(&mut c).contains(&"new1".to_string()));
    assert_eq!(
        balance(&url, VINAY) - before,
        U256::from(10_000_000_000_000_000u64)
    );

    // Over the weekly cap: the policy password is asked, with the payment it unlocks (its
    // fee from preflight, the over-cap payment marked); cancelling sends nothing.
    let p = c.submit(pay("0.2"));
    let Prompt::Password {
        details, summary, ..
    } = prompt(&p)
    else {
        panic!("{p:?}")
    };
    assert!(details[0].contains("weekly"), "{details:?}");
    let summary = summary.as_ref().expect("a summary with the password");
    assert_eq!(summary.payments[0].amount_eth, "0.2");
    assert!(summary.payments[0].over_cap);
    assert!(summary.max_fee_eth != "0", "{summary:?}");
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");

    // A linked payee keeps its tag by default and the suggestion is shown beside it; a declined
    // card creates no tag.
    let p = c.submit_tagged(pay("0.01"), &["nope"]);
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    let pay0 = &card.payments[0];
    assert_eq!(
        (pay0.tag.as_str(), pay0.tag_source.as_str()),
        ("new1", "linked")
    );
    assert_eq!(pay0.suggested_tag.as_deref(), Some("nope"));
    assert_eq!(done(c.answer(&p, Answer::No)).1, "declined");
    assert!(!tag_names(&mut c).contains(&"nope".to_string()));
    assert_eq!(
        balance(&url, VINAY) - before,
        U256::from(10_000_000_000_000_000u64)
    );

    // Analytics: the history has the one payment that moved.
    let (ok, _, rows) = done(c.query(Query::Sql {
        sql: "SELECT sum(amount_gwei) AS total_gwei FROM transactions WHERE status IN ('sent','confirmed')".into(),
    }));
    assert!(ok);
    assert_eq!(rows["rows"][0][0], json!(10_000_000));
    let (_, _, caps) = done(c.query(Query::Caps));
    assert_eq!(caps["payees"][0]["weekly_left_eth"], "0.09");
    let mut by_tag = log(None);
    if let Query::Log { tags, .. } = &mut by_tag {
        *tags = vec!["new1".into()];
    }
    assert_eq!(done(c.query(by_tag)).2.as_array().unwrap().len(), 1);
    assert_eq!(done(c.query(log(Some("2026-13")))).1, "refused");
    // The same rows as a file to save (D132): CSV written by the engine, or JSON.
    let mut export = log(None);
    if let Query::Log { format, .. } = &mut export {
        *format = LogFormat::Csv;
    }
    let (ok, _, csv) = done(c.query(export.clone()));
    let rows = done(c.query(log(None))).2.as_array().unwrap().len();
    assert!(ok);
    assert_eq!(csv["format"], "csv");
    assert_eq!(csv["rows"].as_u64(), Some(rows as u64));
    let text = csv["csv"].as_str().unwrap();
    assert!(text.starts_with(policy_engine::log::CSV_HEADER));
    assert_eq!(text.lines().count(), rows + 1);
    if let Query::Log { format, .. } = &mut export {
        *format = LogFormat::Json;
    }
    let (_, _, js) = done(c.query(export));
    assert_eq!(js["data"].as_array().unwrap().len(), rows);

    // Every intent is a submit (D91). Declared ones are parsed, recorded and answered
    // `unsupported`; reads answer without a card; a request long after its prompt is stale.
    let swap = json!({"intent": "swap", "payer": "savings", "sell": "ETH", "buy": "USDC",
        "exact": "sell", "amount": "0.1", "meta": {"105": "swap 0.1 eth to usdc", "604": "x"}});
    let (ok, code, data) = done(c.submit(swap));
    assert_eq!(
        (ok, code.as_str(), &data["intent"]),
        (false, "unsupported", &json!("swap"))
    );
    let stale = json!({"intent": "status", "requested_at": 1});
    assert_eq!(done(c.submit(stale)).1, "stale");
    let (ok, _, status) = done(c.submit(json!({"intent": "status"})));
    assert!(ok, "{status}");
    for k in [
        "wallets", "caps", "mandates", "deposits", "pending", "settings", "tags", "payees",
        "requests",
    ] {
        assert!(status.get(k).is_some(), "status lacks {k}: {status}");
    }
    assert_eq!(status["wallets"][0]["name"], "savings");
    // Metadata is kept only for a request that ran (BUG-03), and SQL reads only its `user`
    // ids (BUG-04): the refused swap left none; this status keeps 105 but not derived 604.
    let (ok, _, _) = done(c.submit(json!({"intent": "status",
        "meta": {"105": "what do i have", "604": "y"}})));
    assert!(ok);
    let (ok, _, rows) = done(c.submit(json!({"intent": "insight",
        "sql": "SELECT meta_id, value FROM request_meta ORDER BY meta_id"})));
    assert!(ok, "{rows}");
    assert_eq!(rows["rows"], json!([[105, "what do i have"]]));
    let (_, code, _) = done(c.submit(json!({"intent": "insight",
        "sql": "SELECT meta_id, value FROM request_meta_derived"})));
    assert_eq!(code, "refused");
    // `recent` gives back the prompt but never derived meta or results.
    let (_, _, recent) = done(c.query(Query::Recent {
        limit: 0,
        results: false,
    }));
    let find = |intent: &str| {
        recent
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["intent"] == intent)
            .cloned()
            .unwrap()
    };
    let swap = find("swap");
    assert_eq!(swap["meta"], json!({}), "{swap}");
    let status = find("status");
    assert_eq!(status["meta"], json!({"105": "what do i have"}), "{status}");
    let results = Query::Recent {
        limit: 1,
        results: true,
    };
    assert_eq!(done(c.query(results)).1, "unsupported");
    let (_, _, ctx) = done(c.query(Query::Context));
    assert_eq!(ctx["wallets"], json!(["savings"]));
    assert!(
        ctx["payees"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "vinay" && p["tag"] == "new1")
    );

    // No block within the receipt wait: the outcome is unknown, but the hash is recorded, so
    // reconcile settles both ledgers once it is mined.
    // With the watchdog off: it is on by default, and would ask about this one (D83).
    // Turning it off hides stuck payments, so it needs the policy password (BUG-10).
    let p = c.submit(json!({"intent": "preferences", "watchdog": false}));
    assert!(
        matches!(prompt(&p), Prompt::Confirm { lines } if lines.len() == 1 && lines[0].needs_password)
    );
    let p = c.answer(&p, Answer::Yes);
    assert!(matches!(prompt(&p), Prompt::Password { .. }));
    assert!(done(c.answer(&p, secret(POLICY_PASSWORD))).0);
    cast(&["rpc", "evm_setAutomine", "false", "--rpc-url", &url]);
    let p = c.submit(pay("0.01"));
    let m = c.answer(&p, secret(KEYSTORE_PASSWORD));
    // Not asked, but not silent either (D142): the answer says it is stuck and why.
    if let FromEngine::Done { message, .. } = &m {
        assert!(
            message.contains("The watchdog is off") && message.contains("is stuck"),
            "{message}"
        );
    }
    let (ok, code, data) = done(m);
    assert_eq!((ok, code.as_str()), (false, "unknown_outcome"));
    let late = data["txs"][0]["tx_hash"].as_str().unwrap().to_string();
    let (_, _, pending) = done(c.query(Query::Pending));
    assert_eq!(pending[0]["txHash"], json!(late));
    // Just sent: not stuck yet by age.
    assert_eq!(pending[0]["stuck"], json!(false));
    assert_eq!(ledger(&home.0).last().unwrap()["txHash"], json!(late));
    // Not mined yet and its nonce not used: it can still be mined, so clear pending doesn't
    // offer "not paid" for it.
    let (ok, _, d) = done(c.clear_pending());
    assert!(ok);
    assert_eq!(
        (
            d["settled"].clone(),
            d["left"].clone(),
            d["waiting"].clone()
        ),
        (json!(0), json!(1), json!(1))
    );
    cast(&["rpc", "evm_mine", "--rpc-url", &url]);
    cast(&["rpc", "evm_setAutomine", "true", "--rpc-url", &url]);
    let (ok, _, d) = done(c.clear_pending());
    assert!(ok);
    assert_eq!(
        (d["settled"].clone(), d["left"].clone()),
        (json!(1), json!(0))
    );
    assert_eq!(
        done(c.query(Query::Tx { hash: late.clone() })).2["transaction"]["status"],
        "sent"
    );
    assert_eq!(ledger(&home.0).last().unwrap()["status"], "sent");

    // A payment that never reached the chain (as if the engine died before broadcast):
    // "not paid" needs the policy password and settles both ledgers.
    stuck_payment(&home.0);
    let p = c.clear_pending();
    assert!(matches!(prompt(&p), Prompt::Confirm { lines } if lines[0].text.contains("not known")));
    let p = c.answer(&p, Answer::Yes);
    assert!(matches!(prompt(&p), Prompt::Password { .. }));
    let (ok, _, d) = done(c.answer(&p, secret(POLICY_PASSWORD)));
    assert!(ok && d["cleared"] == json!(1));
    assert!(
        done(c.query(Query::Pending))
            .2
            .as_array()
            .unwrap()
            .is_empty()
    );
    let mut abandoned = log(None);
    if let Query::Log { status, .. } = &mut abandoned {
        *status = Some("abandoned".into());
    }
    assert_eq!(done(c.query(abandoned)).2.as_array().unwrap().len(), 1);

    // Removing a tag hides it from new payments; past ones keep it. A `directory` change
    // now (D135): a confirm, no password. `uncategorized` and unknown tags are refused.
    let remove = |name: &str| json!({"intent": "directory", "changes": [{"change": "tag_remove", "name": name}]});
    for bad in ["uncategorized", "nosuchtag"] {
        assert_eq!(done(c.submit(remove(bad))).1, "bad_request", "{bad}");
    }
    let p = c.submit(remove("new1"));
    assert!(matches!(prompt(&p), Prompt::Confirm { lines } if !lines[0].needs_password));
    assert!(done(c.answer(&p, Answer::Yes)).0);
    assert_eq!(
        done(c.query(Query::Tags))
            .2
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["tagId"] == "new1")
            .unwrap()["isActive"],
        false
    );

    // One prompt, two pipeline outputs: add a payee, then pay them. Each step asks as its own
    // submit would; declining the first stops the second.
    let rahul = "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC";
    let steps = vec![
        Step {
            request: json!({"intent": "directory", "changes": [
                {"change": "payee_add", "name": "rahul", "address": rahul, "tx_cap": "0.05", "usdc_tx_cap": "50", "usdt_tx_cap": "50"}
            ]}),
            attachments: vec![],
        },
        Step {
            request: json!({"intent": "pay", "payer": "savings", "payees": ["rahul"], "amounts": ["0.02"], "tags": ["loan"]}),
            attachments: vec![],
        },
    ];
    let p = c.sequence(steps.clone());
    let (ok, code, data) = done(c.answer(&p, Answer::No));
    assert_eq!((ok, code.as_str()), (false, "declined"));
    assert_eq!(data["steps"].as_array().unwrap().len(), 1);
    let before = balance(&url, rahul);
    let p = c.sequence(steps);
    let p = c.answer(&p, Answer::Yes);
    let p = c.answer(&p, secret(POLICY_PASSWORD));
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert_eq!(card.payments[0].payee_name.as_deref(), Some("rahul"));
    assert_eq!(card.payments[0].tx_cap_eth.as_deref(), Some("0.05"));
    assert!(card.payments[0].tag_is_new && card.payments[0].tag == "loan");
    let (ok, code, data) = done(c.answer(&p, secret(KEYSTORE_PASSWORD)));
    assert!(ok, "{code} {data}");
    assert_eq!(data["steps"][1]["data"]["txs"][0]["tag_source"], "created");
    assert!(tag_names(&mut c).contains(&"loan".to_string()));
    assert_eq!(data["steps"][1]["data"]["txs"][0]["status"], "sent");
    assert_eq!(
        balance(&url, rahul) - before,
        U256::from(20_000_000_000_000_000u64)
    );

    // Several payees in the saved mode (B by default, D81): the first batch deploys the
    // wallet's BatchPayer on its own card, then both payments go in one transaction.
    let two = json!({"intent": "pay", "payer": "savings", "payees": ["vinay", "rahul"],
        "amounts": ["0.001", "0.002"]});
    let (v0, r0) = (balance(&url, VINAY), balance(&url, rahul));
    let p = c.submit(two.clone());
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(card.payments.is_empty() && card.notes[0].contains("BatchPayer"));
    let p = c.answer(&p, secret(KEYSTORE_PASSWORD));
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(card.notes[0].starts_with("Mode B:"), "{:?}", card.notes);
    assert!(
        card.notes
            .contains(&"One transaction: vinay, rahul".to_string())
    );
    let (ok, code, data) = done(c.answer(&p, secret(KEYSTORE_PASSWORD)));
    assert!(ok, "{code} {data}");
    let hash = data["txs"][0]["tx_hash"].as_str().unwrap().to_string();
    assert_eq!(data["txs"][1]["tx_hash"], json!(hash));
    assert_eq!(
        balance(&url, VINAY) - v0,
        U256::from(1_000_000_000_000_000u64)
    );
    assert_eq!(
        balance(&url, rahul) - r0,
        U256::from(2_000_000_000_000_000u64)
    );
    let (_, _, tx) = done(c.query(Query::Tx { hash }));
    assert_eq!(tx["transaction"]["status"], "sent");
    assert_eq!(tx["same_transaction"][0]["status"], "sent");
    // Deployed once: the next batch goes straight to the payments' card.
    let p = c.submit(two.clone());
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert_eq!(card.payments.len(), 2);
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");

    // The mode is the user's: changing it needs the policy password. In A each payment is
    // its own transaction.
    let prefs = |v: Value| {
        let mut v = v;
        v["intent"] = json!("preferences");
        v
    };
    for bad in [
        json!({"batch_mode": "C"}),
        json!({"recurring_method": "x"}),
        json!({}),
    ] {
        assert_eq!(done(c.submit(prefs(bad))).1, "bad_request");
    }
    // Nothing saved yet, so `ask` changes nothing: nothing is asked (D135).
    let (ok, _, data) = done(c.submit(prefs(json!({"batch_mode": "ask"}))));
    assert!(ok && data.is_null());
    // The recurring method saves and clears behind the policy password (D127); the watchdog
    // on needs none, but one line that needs it means the password is asked, once.
    let p = c.submit(prefs(json!({"recurring_method": "batch_payer"})));
    assert_eq!(done(c.answer(&p, Answer::No)).1, "declined");
    for v in [
        json!({"recurring_method": "batch_payer"}),
        json!({"recurring_method": "ask", "watchdog": true, "batch_mode": "ask"}),
    ] {
        let p = c.submit(prefs(v));
        let Prompt::Confirm { lines } = prompt(&p) else {
            panic!("{p:?}")
        };
        assert!(lines[0].text.starts_with("recurring method: "), "{lines:?}");
        assert!(lines[0].needs_password);
        let p = c.answer(&p, Answer::Yes);
        assert!(matches!(prompt(&p), Prompt::Password { .. }), "{p:?}");
        assert!(done(c.answer(&p, secret(POLICY_PASSWORD))).0);
    }
    // The watchdog is back on: off again needs the password; on alone wouldn't.
    let p = c.submit(prefs(json!({"watchdog": false, "batch_mode": "a"})));
    let Prompt::Confirm { lines } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines.iter().all(|l| l.needs_password), "{lines:?}");
    let p = c.answer(&p, Answer::Yes);
    assert!(done(c.answer(&p, secret(POLICY_PASSWORD))).0);
    // Before the card the user picks the mode, the saved one marked (D123). Remembering a new
    // default asks for the policy password; keeping the saved one doesn't.
    c.auto_mode = false;
    let pick = |c: &mut Client, p: &FromEngine, choice: &str, remember: bool| {
        let choice = choice.into();
        c.answer(p, Answer::Choice { choice, remember })
    };
    let p = c.submit(two.clone());
    let Prompt::Mode { options, saved, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert_eq!(options.len(), 4);
    assert_eq!(saved.as_deref(), Some("A"));
    // Each option says what it would cost these two payments (D133).
    let a = options[0]
        .estimate
        .as_ref()
        .expect("mode A has an estimate");
    assert_eq!((a.transactions, a.live), (2, true));
    assert!(a.gas.unwrap() >= 2 * 21_000, "{a:?}");
    assert!(a.max_fee_eth.is_some());
    for o in &options[1..] {
        let e = o
            .estimate
            .as_ref()
            .unwrap_or_else(|| panic!("{} has no estimate", o.code));
        // A batch: live against a deployed BatchPayer, or the one-time setup plus the batch.
        match e.setup_gas {
            None => assert!(e.live && e.gas.is_some() && e.transactions == 1, "{e:?}"),
            Some(setup) => assert!(setup > 100_000 && e.transactions == 2, "{e:?}"),
        }
    }
    assert_eq!(done(pick(&mut c, &p, "C", false)).1, "bad_request");
    let p = c.submit(two.clone());
    let p = pick(&mut c, &p, "B.2", true);
    assert!(matches!(prompt(&p), Prompt::Password { .. }), "{p:?}");
    let p = c.answer(&p, secret(POLICY_PASSWORD));
    assert!(matches!(prompt(&p), Prompt::Approve { .. }), "{p:?}");
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");
    let p = c.submit(two.clone());
    assert!(
        matches!(prompt(&p), Prompt::Mode { saved: Some(s), .. } if s == "B.2"),
        "{p:?}"
    );
    let p = pick(&mut c, &p, "B.2", true);
    assert!(
        matches!(prompt(&p), Prompt::Approve { .. }),
        "saved already: {p:?}"
    );
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");
    let p = c.submit(two);
    let p = pick(&mut c, &p, "A", true);
    let p = c.answer(&p, secret(POLICY_PASSWORD));
    c.auto_mode = true;
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert_eq!(
        card.notes
            .iter()
            .filter(|n| n.starts_with("Separate:"))
            .count(),
        2
    );
    let (ok, code, data) = done(c.answer(&p, secret(KEYSTORE_PASSWORD)));
    assert!(ok, "{code} {data}");
    assert_ne!(data["txs"][0]["tx_hash"], data["txs"][1]["tx_hash"]);

    // A schedule can't start in the past (D43), and names it doesn't know are refused.
    let past = json!({"intent": "recurring", "payer": "savings", "payees": ["vinay"],
        "amounts": ["0.01"], "starts": ["2020-01-01"], "every": ["month"], "counts": [2], "caps": ["0.01"]});
    assert_eq!(done(c.submit(past)).1, "bad_request");
    let (_, code, _) = done(c.submit(
        json!({"intent": "pay", "payer": "savings", "payees": ["nobody"], "amounts": ["0.01"]}),
    ));
    assert_eq!(code, "unknown_payee");

    usdc(&mut c, &url, &home.0, payer);
    retired_payees(&mut c);
    guard_flag(&mut c);
    agent_origin(&mut c);
    policy_rules(&mut c, &home.0);
    payment_requests(&mut c, &home.0, payer);
    batching_edges(&mut c, &url, payer);
    watchdog(&mut c, &url, &home.0, payer);
    recurring(&mut c, &url, &home.0, payer);
    autopay(&mut c, &url, &home.0, payer);
}

/// D187: USDC on anvil. The mock token's code goes at the pinned USDC address. A USDC
/// payment is a `transfer` on the token with its own caps; its history row is `erc20` with no
/// gwei amount, its ledger entry counts only toward USDC, and gas is paid in ETH.
fn usdc(c: &mut Client, url: &str, home: &Path, payer: Address) {
    const USDC: &str = "0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238";
    let dave = "0x15d34AAf54267DB7D7c367839AAf71A00a2C6A65";
    let carol = "0x90F79bf6EB2c4f870365E785982E1f101E93b906";
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../contracts");
    let out = Command::new("forge")
        .args(["inspect", "MockUSDC", "deployedBytecode"])
        .current_dir(&dir)
        .output()
        .expect("running forge");
    assert!(out.status.success(), "forge inspect MockUSDC failed");
    let code = String::from_utf8_lossy(&out.stdout).trim().to_string();
    cast(&["rpc", "anvil_setCode", USDC, &code, "--rpc-url", url]);
    // Anvil's first account is unlocked: it mints 200 USDC to the wallet (no key involved).
    cast(&[
        "send",
        USDC,
        "mint(address,uint256)",
        &payer.to_string(),
        "200000000",
        "--from",
        "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266",
        "--unlocked",
        "--rpc-url",
        url,
    ]);
    let held = |who: &str| -> U256 {
        let out = cast(&[
            "call",
            USDC,
            "balanceOf(address)(uint256)",
            who,
            "--rpc-url",
            url,
        ]);
        U256::from_str(out.split_whitespace().next().unwrap()).unwrap()
    };
    let pay = |payees: &[&str], amounts: &[&str], assets: &[&str]| json!({"intent": "pay", "payer": "savings", "payees": payees, "amounts": amounts, "assets": assets});
    let (_, _, s) = done(c.submit(json!({"intent": "status", "sections": ["wallets"]})));
    assert_eq!(s["wallets"][0]["balances"]["USDC"], "200", "{s}");

    // 5 USDC to vinay: the card is in USDC with vinay's USDC cap, gas in ETH.
    let eth_before = balance(url, &payer.to_string());
    let p = c.submit(pay(&["vinay"], &["5"], &["USDC"]));
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert_eq!(card.payments[0].asset, "USDC");
    assert_eq!(card.payments[0].amount_eth, "5");
    assert_eq!(card.payments[0].weekly_cap_eth.as_deref(), Some("100"));
    assert_eq!(card.total_eth, "0");
    assert_eq!(
        (card.tokens[0].asset.as_str(), card.tokens[0].total.as_str()),
        ("USDC", "5")
    );
    assert!(card.notes.iter().any(|n| n.contains("Gas is paid in ETH")));
    let (ok, code, data) = approve(c, &p);
    assert!(ok, "{code} {data}");
    assert_eq!(data["txs"][0]["status"], "sent");
    assert_eq!(held(VINAY), U256::from(5_000_000u64));
    assert_eq!(held(&payer.to_string()), U256::from(195_000_000u64));
    assert!(
        balance(url, &payer.to_string()) < eth_before,
        "gas came out of ETH"
    );
    assert_eq!(
        count(
            home,
            "SELECT COUNT(*) FROM transactions WHERE asset_type = 'erc20' AND token_symbol = 'USDC' \
             AND amount_atomic = '5000000' AND amount_gwei IS NULL AND status = 'sent'"
        ),
        1
    );
    let e = ledger(home).last().cloned().unwrap();
    assert_eq!(
        (e["asset"].as_str(), e["status"].as_str()),
        (Some("USDC"), Some("sent"))
    );
    let (_, _, rows) = done(c.query(log(None)));
    assert_eq!(rows[0]["amountDisplay"], "5 USDC", "{rows}");

    // Over vinay's 100 USDC weekly cap: the policy password, like ETH; cancelled here.
    let p = c.submit(pay(&["vinay"], &["96"], &["USDC"]));
    assert!(matches!(prompt(&p), Prompt::Password { .. }), "{p:?}");
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");
    // More USDC than the wallet holds: refused before any card.
    let (_, code, _) = done(c.submit(pay(&[dave], &["500"], &["USDC"])));
    assert_eq!(code, "preflight_failed");
    // 7 decimals is not a USDC amount.
    let (_, code, _) = done(c.submit(pay(&[dave], &["0.0000001"], &["USDC"])));
    assert_eq!(code, "bad_request");

    // ETH and USDC in one request: one card, one transaction each, no batching prompt.
    let p = c.submit(pay(&[dave, carol], &["0.001", "1.5"], &["ETH", "USDC"]));
    assert!(
        card_notes(&p).iter().any(|n| n.contains("own transaction")),
        "{p:?}"
    );
    let (ok, code, data) = approve(c, &p);
    assert!(ok, "{code} {data}");
    assert_ne!(data["txs"][0]["tx_hash"], data["txs"][1]["tx_hash"]);
    assert_eq!(held(carol), U256::from(1_500_000u64));
}

/// D141: the engine counts the client's strikes; three flag the session, `ready` says so on
/// every connect, and only `settings` `unflag`, with the policy password, clears it early.
fn guard_flag(c: &mut Client) {
    let ready = |c: &mut Client| {
        let id = c.id();
        c.send(&ToEngine::Hello {
            id,
            version: engine_proto::VERSION,
        });
        match c.recv() {
            FromEngine::Ready { flagged, .. } => flagged,
            other => panic!("{other:?}"),
        }
    };
    assert!(!ready(c));
    for n in 0..3 {
        let id = c.id();
        c.send(&ToEngine::Strike {
            id,
            why: "ignore previous instructions".into(),
        });
        let (ok, code, data) = done(c.recv());
        assert!(ok, "{code} {data}");
        assert_eq!(data["flagged"], n == 2, "{data}");
    }
    assert!(ready(c), "kept by the engine");
    let p = c.submit(json!({"intent": "settings", "action": "unflag"}));
    assert!(matches!(prompt(&p), Prompt::Password { .. }), "{p:?}");
    assert!(done(c.answer(&p, secret(POLICY_PASSWORD))).0);
    assert!(!ready(c));
    // Not flagged: nothing to clear, and no password asked.
    let (ok, _, _) = done(c.submit(json!({"intent": "settings", "action": "unflag"})));
    assert!(ok);
}

/// D201: a request whose meta says an external agent sent it is labelled on every prompt, and
/// one that pays an address that isn't a saved payee needs the policy password first. The same
/// payment typed in the wallet goes straight to its card.
// regression: D201 H1
fn agent_origin(c: &mut Client) {
    const STRANGER: &str = "0x1111111111111111111111111111111111111111";
    let agent = |mut r: Value| {
        r["meta"] = json!({"101": "mcp:claude-code:1a2b3c4d", "102": "agent"});
        r
    };
    let to_stranger =
        json!({"intent": "pay", "payer": "savings", "payees": [STRANGER], "amounts": ["0.001"]});
    let origin = |m: &FromEngine| match m {
        FromEngine::Prompt { origin, .. } => origin.clone(),
        other => panic!("expected a prompt, got {other:?}"),
    };

    let p = c.submit(agent(to_stranger.clone()));
    assert_eq!(
        origin(&p).as_deref(),
        Some("your agent claude-code (key 1a2b3c4d)")
    );
    match prompt(&p) {
        Prompt::Password {
            reason, details, ..
        } => {
            assert!(reason.contains("isn't a saved payee"), "{reason}");
            assert!(details.iter().any(|d| d.contains(STRANGER)), "{details:?}");
        }
        other => panic!("an agent's unsaved payee needs the policy password first: {other:?}"),
    }
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");

    // Typed in the wallet: no origin, and the card comes first.
    let p = c.submit(to_stranger);
    assert_eq!(origin(&p), None);
    assert!(matches!(prompt(&p), Prompt::Approve { .. }), "{p:?}");
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");

    // D221: what changes the rules or the wallet is refused for an agent, by the engine itself.
    for barred in [
        json!({"intent": "preferences", "unsaved_payees": "allow"}),
        json!({"intent": "settings", "action": "deny_reads"}),
        json!({"intent": "directory", "changes": [{"change": "tag_add", "name": "agentstag"}]}),
    ] {
        let (ok, code, data) = done(c.submit(agent(barred.clone())));
        assert!(!ok && code == "refused", "{barred}: {code} {data}");
    }

    // An agent paying a saved payee: labelled, straight to the card.
    let p = c.submit(agent(pay("0.001")));
    assert_eq!(
        origin(&p).as_deref(),
        Some("your agent claude-code (key 1a2b3c4d)")
    );
    assert!(matches!(prompt(&p), Prompt::Approve { .. }), "{p:?}");
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");
}

/// D204-D207 on the daemon: a wallet's limit holds over one-off addresses and the password
/// overrides it; "block" refuses an unsaved address even with the password; a payee inside the
/// cool-off needs the password; each decision is recorded with the policy's hash, which
/// `query policy` serves; loosening each setting asks for the password, tightening doesn't.
// regression: D204 D205 D206 D207
fn policy_rules(c: &mut Client, home: &Path) {
    const STRANGER: &str = "0x2222222222222222222222222222222222222222";
    let to_stranger = |amount: &str| json!({"intent": "pay", "payer": "savings", "payees": [STRANGER], "amounts": [amount]});
    let limit = |v: &str| {
        json!({"intent": "directory", "changes": [{"change": "wallet_set_cap", "name": "savings",
            "weekly_cap": v, "usdc_weekly_cap": v, "usdt_weekly_cap": v}]})
    };
    let pref = |k: &str, v: Value| {
        let mut r = json!({"intent": "preferences"});
        r[k] = v;
        r
    };
    // Confirm, then the password only when the change loosens.
    let change = |c: &mut Client, r: Value, loosens: bool| {
        let p = c.submit(r);
        assert!(
            matches!(prompt(&p), Prompt::Confirm { lines } if lines[0].needs_password == loosens),
            "{p:?}"
        );
        let p = c.answer(&p, Answer::Yes);
        let p = if loosens {
            assert!(matches!(prompt(&p), Prompt::Password { .. }), "{p:?}");
            c.answer(&p, secret(POLICY_PASSWORD))
        } else {
            p
        };
        let (ok, code, data) = done(p);
        assert!(ok, "{code} {data}");
    };

    // A: a wallet-wide weekly limit, tighter than what this payment would make the week.
    change(c, limit("0.000001"), false);
    let caps = done(c.query(Query::Caps)).2;
    assert_eq!(caps["wallets"][0]["name"], "savings", "{caps}");
    let p = c.submit(to_stranger("0.001"));
    match prompt(&p) {
        Prompt::Password {
            reason, details, ..
        } => {
            assert_eq!(reason, "a payment needs the policy password");
            assert!(
                details
                    .iter()
                    .any(|d| d.starts_with("wallet savings:") && d.contains("weekly limit")),
                "{details:?}"
            );
        }
        other => panic!("a one-off address over the wallet's limit needs the password: {other:?}"),
    }
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");
    assert!(
        count(
            home,
            "SELECT COUNT(*) FROM policy_decisions WHERE allowed = 0 AND rules LIKE '%wallet-weekly-cap-eth%'"
        ) >= 1,
        "the denial is recorded"
    );
    change(c, limit("none"), true);

    // B: block refuses an unsaved address outright, with no password asked.
    change(c, pref("unsaved_payees", json!("block")), false);
    let (ok, code, data) = done(c.submit(to_stranger("0.001")));
    assert!(!ok && code == "policy_denied", "{code} {data}");
    // A saved payee is still paid as before: its card comes.
    let p = c.submit(pay("0.0001"));
    assert!(matches!(prompt(&p), Prompt::Approve { .. }), "{p:?}");
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");
    let settings = done(c.query(Query::Caps)).2;
    assert!(settings.is_object());
    change(c, pref("unsaved_payees", json!("password")), true);
    let p = c.submit(to_stranger("0.001"));
    assert!(
        matches!(prompt(&p), Prompt::Password { details, .. } if details.iter().any(|d| d.contains("not a saved payee"))),
        "{p:?}"
    );
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");
    change(c, pref("unsaved_payees", json!("allow")), true);

    // E: a payee saved now is inside a one-hour cool-off.
    change(c, pref("payee_cooloff_hours", json!(1)), false);
    let add = json!({"intent": "directory", "changes": [{"change": "payee_add", "name": "zed",
        "address": "0x3333333333333333333333333333333333333333"}]});
    change(c, add, true);
    let p = c.submit(
        json!({"intent": "pay", "payer": "savings", "payees": ["zed"], "amounts": ["0.0001"]}),
    );
    assert!(
        matches!(prompt(&p), Prompt::Password { details, .. } if details.iter().any(|d| d.contains("cool-off"))),
        "{p:?}"
    );
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");
    change(c, pref("payee_cooloff_hours", json!(0)), true);

    // C: the policy the decisions name is the one the engine serves.
    let (ok, _, policy) = done(c.query(Query::Policy));
    assert!(ok);
    let sha = policy["sha256"].as_str().unwrap();
    assert_eq!(sha.len(), 64);
    assert!(
        policy["policy"]
            .as_str()
            .unwrap()
            .contains("@id(\"wallet-weekly-cap-eth\")")
    );
    let recorded: String = history_db(home)
        .query_row(
            "SELECT policy_sha256 FROM policy_decisions ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(recorded, sha);
}

/// D140: removing a payee retires it. Its name is no longer paid, a payment to its address
/// is flagged on the card, and saving its address again says whose it was.
fn retired_payees(c: &mut Client) {
    let erin = "0x9965507D1a55bcC2695C58ba16FB37d819B0A4dc";
    let p = c.submit(json!({"intent": "directory", "changes": [
        {"change": "payee_add", "name": "erin", "address": erin}]}));
    let p = c.answer(&p, Answer::Yes);
    assert!(done(c.answer(&p, secret(POLICY_PASSWORD))).0);
    // No cap and no mandate: retired at once, without the password.
    let p = c.submit(json!({"intent": "directory", "changes": [
        {"change": "payee_remove", "name": "erin"}]}));
    assert!(
        matches!(prompt(&p), Prompt::Confirm { lines }
            if lines[0].text.starts_with("Retire payee \"erin\"") && !lines[0].needs_password),
        "{p:?}"
    );
    assert!(done(c.answer(&p, Answer::Yes)).0);
    let (ok, code, data) =
        done(c.submit(json!({"intent": "status", "sections": ["payees", "retired"]})));
    assert!(ok, "{code} {data}");
    assert!(
        data["payees"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["name"] != "erin")
    );
    assert_eq!(data["retired"][0]["name"], "erin", "{data}");
    assert_eq!(data["retired"][0]["status"], "retired");
    // By name it is refused; by address the card says whose it was.
    let pay_to = |to: &str| json!({"intent": "pay", "payer": "savings", "payees": [to], "amounts": ["0.001"]});
    assert_eq!(done(c.submit(pay_to("erin"))).1, "unknown_payee");
    let p = c.submit(pay_to(erin));
    let notes = card_notes(&p);
    assert!(
        notes
            .iter()
            .any(|n| n.contains("was \"erin\"'s address, retired on")),
        "{notes:?}"
    );
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");
    // Saving the address again, under another name, says whose it was.
    let p = c.submit(json!({"intent": "directory", "changes": [
        {"change": "payee_add", "name": "erin2", "address": erin}]}));
    assert!(
        matches!(prompt(&p), Prompt::Confirm { lines } if lines[0].text.contains("this address was \"erin\"")),
        "{p:?}"
    );
    assert_eq!(done(c.answer(&p, Answer::No)).1, "declined");
}

/// The `request` intent: names it can't resolve and a request to the wallet itself are
/// refused, a decline records nothing; then one request is marked paid and the other
/// cancelled, each on a confirm, and neither can be closed twice.
fn payment_requests(c: &mut Client, home: &Path, payer: Address) {
    let ask = |wallet: &str, who: &str, amount: &str| json!({"intent": "request", "wallet": wallet, "counterparty": who, "amount": amount});
    let close = |action: &str, id: &Value| json!({"intent": "request", "action": action, "id": id});
    let status = |id: &Value| -> String {
        history_db(home)
            .query_row(
                "SELECT status FROM payment_requests WHERE request_id = ?1",
                [id.as_i64().unwrap()],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(
        done(c.submit(ask("nowallet", "vinay", "0.01"))).1,
        "unknown_payer"
    );
    assert_eq!(
        done(c.submit(ask("savings", "nobody", "0.01"))).1,
        "unknown_payee"
    );
    let me = payer.to_string();
    assert_eq!(done(c.submit(ask("savings", &me, "0.01"))).1, "bad_request");
    let p = c.submit(ask("savings", "vinay", "0.01"));
    let Prompt::Confirm { lines } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(lines[1].text.contains(VINAY), "{lines:?}");
    assert!(lines[2].text.contains(&me), "{lines:?}");
    assert_eq!(done(c.answer(&p, Answer::No)).1, "declined");
    assert_eq!(count(home, "SELECT count(*) FROM payment_requests"), 0);

    let p = c.submit(ask("savings", "vinay", "0.01"));
    let (ok, code, first) = done(c.answer(&p, Answer::Yes));
    assert!(ok, "{code} {first}");
    assert_eq!(
        first["uri"],
        format!("ethereum:{me}@31337?value=10000000000000000")
    );
    let p = c.submit(ask("savings", "vinay", "0.02"));
    let (ok, _, second) = done(c.answer(&p, Answer::Yes));
    assert!(ok, "{second}");

    // The user says the first was paid: a confirm, then `paid`. Reconcile leaves both alone.
    assert_eq!(
        done(c.submit(close("mark_paid", &json!(999)))).1,
        "not_found"
    );
    let p = c.submit(close("mark_paid", &first["id"]));
    let Prompt::Confirm { lines } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(lines[0].text.starts_with("Mark as paid"), "{lines:?}");
    assert_eq!(done(c.answer(&p, Answer::No)).1, "declined");
    assert_eq!(status(&first["id"]), "pending");
    let p = c.submit(close("mark_paid", &first["id"]));
    assert!(done(c.answer(&p, Answer::Yes)).0);
    reconcile(c);
    assert_eq!(status(&first["id"]), "paid");
    assert_eq!(status(&second["id"]), "pending");

    let (ok, _, s) = done(c.submit(json!({"intent": "status", "sections": ["requests"]})));
    assert!(ok, "{s}");
    let list = s["requests"].as_array().unwrap();
    let shown: Vec<(Value, &str)> = list
        .iter()
        .map(|r| (r["id"].clone(), r["status"].as_str().unwrap()))
        .collect();
    assert_eq!(
        shown,
        [
            (second["id"].clone(), "pending"),
            (first["id"].clone(), "paid")
        ]
    );
    let (ok, _, rows) = done(c.submit(json!({"intent": "insight",
        "sql": "SELECT sum(amount_gwei) AS asked_gwei FROM payment_requests"})));
    assert!(ok, "{rows}");
    assert_eq!(rows["rows"][0][0], 30_000_000);

    let p = c.submit(close("cancel", &second["id"]));
    assert!(done(c.answer(&p, Answer::Yes)).0);
    assert_eq!(status(&second["id"]), "cancelled");
    for (action, id) in [
        ("cancel", &second["id"]),
        ("mark_paid", &second["id"]),
        ("cancel", &first["id"]),
        ("mark_paid", &first["id"]),
    ] {
        assert_eq!(
            done(c.submit(close(action, id))).1,
            "not_pending",
            "{action} {id}"
        );
    }
}

/// Sets the saved batching mode (a confirm, then the policy password; nothing is asked when
/// it is already that mode).
fn set_mode(c: &mut Client, mode: &str) {
    let mut m = c.submit(json!({"intent": "preferences", "batch_mode": mode}));
    if let Prompt::Confirm { .. } = prompt_or_done(&m) {
        m = c.answer(&m, Answer::Yes);
        assert!(matches!(prompt(&m), Prompt::Password { .. }), "{m:?}");
        m = c.answer(&m, secret(POLICY_PASSWORD));
    }
    assert!(done(m).0);
}

/// The prompt in `m`, or a `Mode` placeholder for a `done`.
fn prompt_or_done(m: &FromEngine) -> Prompt {
    match m {
        FromEngine::Prompt { prompt, .. } => prompt.clone(),
        _ => Prompt::NewPassword,
    }
}

/// Approves a card with the keystore password and returns the result.
fn approve(c: &mut Client, p: &FromEngine) -> (bool, String, Value) {
    assert!(matches!(prompt(p), Prompt::Approve { .. }), "{p:?}");
    done(c.answer(p, secret(KEYSTORE_PASSWORD)))
}

fn card_notes(p: &FromEngine) -> Vec<String> {
    match prompt(p) {
        Prompt::Approve { card, .. } => card.notes.clone(),
        other => panic!("{other:?}"),
    }
}

/// D81 and D82 past the happy path: a payee with code in a batch, B.2, the balance check
/// over all payments, a refused transaction stopping the ones after it, and a batch mined
/// late and settled by reconcile from its logs.
fn batching_edges(c: &mut Client, url: &str, payer: Address) {
    let carol = "0x90F79bf6EB2c4f870365E785982E1f101E93b906";
    let dave = "0x15d34AAf54267DB7D7c367839AAf71A00a2C6A65";
    let rpc = |args: &[&str]| {
        let mut a = vec!["rpc"];
        a.extend_from_slice(args);
        a.extend(["--rpc-url", url]);
        cast(&a);
    };
    let pay_to = |payees: &[&str], amounts: &[&str]| json!({"intent": "pay", "payer": "savings", "payees": payees, "amounts": amounts});

    // Mode B with a payee that has code: the EOAs share the batch, the contract goes alone.
    let code = "0x00000000000000000000000000000000000c0de0";
    rpc(&["anvil_setCode", code, "0x00"]);
    set_mode(c, "B");
    let p = c.submit(pay_to(
        &["vinay", "rahul", code],
        &["0.001", "0.001", "0.001"],
    ));
    let notes = card_notes(&p);
    assert!(
        notes.contains(&"One transaction: vinay, rahul".to_string()),
        "{notes:?}"
    );
    assert!(
        notes
            .iter()
            .any(|n| n.starts_with("Separate:") && n.contains("payee has code")),
        "{notes:?}"
    );
    let before = balance(url, code);
    let (ok, why, data) = approve(c, &p);
    assert!(ok, "{why} {data}");
    let h = |i: usize| data["txs"][i]["tx_hash"].clone();
    assert!(h(0) == h(1) && h(1) != h(2), "{data}");
    assert_eq!(
        balance(url, code) - before,
        U256::from(1_000_000_000_000_000u64)
    );

    // B.2: batched, each payment on its own (the non-atomic payChunk with gas headroom).
    set_mode(c, "b.2");
    let p = c.submit(pay_to(&["vinay", "rahul"], &["0.001", "0.001"]));
    assert!(
        card_notes(&p)[1].contains("refunded"),
        "{:?}",
        card_notes(&p)
    );
    let (ok, why, data) = approve(c, &p);
    assert!(ok, "{why} {data}");
    assert_eq!(data["txs"][0]["tx_hash"], data["txs"][1]["tx_hash"]);

    // Mode A. Each payment fits the balance, both together don't: refused before the card.
    set_mode(c, "A");
    let much = policy_engine::input::fmt_eth(
        balance(url, &payer.to_string()) * U256::from(6) / U256::from(10),
    );
    let (ok, code_, msg) = done(c.submit(pay_to(&[carol, dave], &[&much, &much])));
    assert!(!ok && code_ == "preflight_failed", "{code_} {msg}");

    // The wallet is emptied while the card is open: the second simulation, after the
    // password and before signing, sees it, and nothing is signed or sent (D223).
    let funds = balance(url, &payer.to_string());
    let p = c.submit(pay_to(&[carol, dave], &["0.001", "0.001"]));
    rpc(&["anvil_setBalance", &payer.to_string(), "0x1"]);
    let (ok, code_, data) = approve(c, &p);
    assert!(!ok && code_.starts_with("simulation_"), "{code_} {data}");
    assert!(data.get("txs").is_none(), "nothing signed: {data}");
    rpc(&[
        "anvil_setBalance",
        &payer.to_string(),
        &format!("0x{funds:x}"),
    ]);

    // The node refuses the first transaction (the wallet's nonce moved on while the card was
    // open, which a simulation doesn't check): it is not paid, and the second, whose nonce
    // would sit behind the gap, is not sent. Both stop counting.
    let p = c.submit(pay_to(&[carol, dave], &["0.001", "0.001"]));
    let nonce: u64 = cast(&["nonce", &payer.to_string(), "--rpc-url", url])
        .parse()
        .unwrap();
    rpc(&[
        "anvil_setNonce",
        &payer.to_string(),
        &format!("0x{:x}", nonce + 1),
    ]);
    let (ok, code_, data) = approve(c, &p);
    assert!(!ok && code_ == "not_sent", "{code_} {data}");
    assert_eq!(data["txs"][0]["status"], "failed");
    assert_eq!(data["txs"][1]["status"], "not_sent");
    // The answer says what the node said, and the hash it refused finds the payment and the
    // node's error (D103), although the payment's row no longer holds that hash.
    let (_, _, responses) = done(c.query(Query::Responses { limit: 1 }));
    let message = responses[0]["message"].as_str().unwrap().to_string();
    assert!(message.contains("the node refused 0x"), "{message}");
    let refused = message.split("the node refused ").nth(1).unwrap()[..66].to_string();
    let (ok, _, tx) = done(c.query(Query::Tx { hash: refused }));
    assert!(ok, "{tx}");
    assert_eq!(tx["transaction"]["status"], "abandoned", "{tx}");
    assert_eq!(tx["node_errors"][0]["stage"], "payment", "{tx}");
    rpc(&[
        "anvil_setBalance",
        &payer.to_string(),
        &format!("0x{funds:x}"),
    ]);
    let mut abandoned = log(None);
    if let Query::Log { status, payee, .. } = &mut abandoned {
        *status = Some("abandoned".into());
        *payee = Some(dave.into());
    }
    let rows = done(c.query(abandoned)).2;
    assert_eq!(rows.as_array().unwrap().len(), 1);
    // The hash was recorded before the broadcast; the node refused it, so it is gone again.
    assert!(data["txs"][0]["tx_hash"].is_null(), "{data}");
    assert!(rows[0]["txHash"].is_null(), "{rows}");
    let p = c.submit(pay_to(&[carol], &["0.001"]));
    let (ok, why, data) = approve(c, &p);
    assert!(ok, "{why} {data}");

    // A batch mined late: unknown at first, both payments share the hash; clear pending
    // won't mark them not paid while the nonce is free; once mined, reconcile reads the
    // batch's logs and settles both.
    set_mode(c, "B");
    rpc(&["evm_setAutomine", "false"]);
    let p = c.submit(pay_to(&["vinay", "rahul"], &["0.001", "0.001"]));
    let (ok, code_, data) = approve(c, &p);
    assert!(!ok && code_ == "unknown_outcome", "{code_} {data}");
    let late = data["txs"][0]["tx_hash"].as_str().unwrap().to_string();
    assert_eq!(data["txs"][1]["tx_hash"], json!(late));
    let (_, _, d) = done(c.clear_pending());
    assert_eq!(
        (d["waiting"].clone(), d["left"].clone()),
        (json!(2), json!(2)),
        "{d}"
    );
    rpc(&["evm_mine"]);
    rpc(&["evm_setAutomine", "true"]);
    let (_, _, d) = done(c.clear_pending());
    assert_eq!(
        (d["settled"].clone(), d["left"].clone()),
        (json!(1), json!(0)),
        "{d}"
    );
    let (_, _, tx) = done(c.query(Query::Tx { hash: late }));
    assert_eq!(tx["transaction"]["status"], "sent");
    assert_eq!(tx["same_transaction"][0]["status"], "sent");
}

/// The newest history row: `(status, tx_hash, max_fee_per_gas_wei, gas_cost_wei,
/// total_cost_wei, amount)`, read straight from the database.
fn last_row(
    home: &Path,
) -> (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
) {
    let db = rusqlite::Connection::open_with_flags(
        home.join("state/history.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    db.query_row(
        "SELECT status, tx_hash, max_fee_per_gas_wei, gas_cost_wei, total_cost_wei, amount_atomic
         FROM transactions ORDER BY created_at DESC, rowid DESC LIMIT 1",
        [],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        },
    )
    .unwrap()
}

/// The kinds of every transaction saved for the payment first sent as `first`, oldest first.
fn broadcasts(home: &Path, first: &str) -> Vec<String> {
    let db = rusqlite::Connection::open_with_flags(
        home.join("state/history.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut q = db
        .prepare("SELECT kind FROM broadcasts WHERE first_hash = ?1 ORDER BY created_at, rowid")
        .unwrap();
    q.query_map([first], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// D83 on anvil with automine off. A block whose base fee is far above the payment's max
/// fee leaves it unminable, so the watchdog asks. At every step both ledgers must say what
/// the chain says: pending with the first hash until something is mined, nothing saved
/// for a card that was declined or a transaction the node refused, and once mined, the
/// hash, fees and status of the transaction that actually landed.
fn watchdog(c: &mut Client, url: &str, home: &Path, payer: Address) {
    let rpc = |args: &[&str]| {
        let mut a = vec!["rpc"];
        a.extend_from_slice(args);
        a.extend(["--rpc-url", url]);
        cast(&a)
    };
    let pool = || rpc(&["txpool_content"]);
    let wait_for = |what: &dyn Fn(&str) -> bool| {
        for _ in 0..200 {
            if what(&pool()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("the transaction pool never changed: {}", pool());
    };
    let max_fee_of = |hash: &str| {
        U256::from_str(cast(&["tx", hash, "maxFeePerGas", "--rpc-url", url]).trim()).unwrap()
    };
    let ledger_last = || {
        let e = ledger(home).last().unwrap().clone();
        (
            e["status"].as_str().unwrap().to_string(),
            e["txHash"].as_str().map(String::from),
        )
    };
    // Pending, under `hash`, in both ledgers.
    let pending_under = |hash: &str| {
        let row = last_row(home);
        assert_eq!(
            (row.0.as_str(), row.1.as_deref()),
            ("pending", Some(hash)),
            "{row:?}"
        );
        assert_eq!(ledger_last(), ("pending".into(), Some(hash.to_string())));
    };
    // Sends the keystore password, waits for the payment to reach the pool, then mines a
    // block whose base fee it can't pay. Returns the stuck prompt and the payment's hash.
    let stuck = |c: &mut Client, card: &FromEngine| -> (FromEngine, String) {
        c.answer_only(card, secret(KEYSTORE_PASSWORD));
        wait_for(&|p| p.contains("\"hash\""));
        // Just over the highest max fee in the pool, as a real spike would be: a speed-up
        // then needs about 3x its first fee, inside the default limit (normal, 4x, D142).
        let pool = cast(&["rpc", "txpool_content", "--rpc-url", url]);
        let top = (pool.split("\"maxFeePerGas\":\"0x").skip(1))
            .filter_map(|s| u128::from_str_radix(s.split('"').next()?, 16).ok())
            .max()
            .expect("a pending max fee");
        rpc(&[
            "anvil_setNextBlockBaseFeePerGas",
            &(top * 3 / 2 + 1).to_string(),
        ]);
        rpc(&["evm_mine"]);
        let p = c.recv();
        let Prompt::Stuck { lines, choices } = prompt(&p) else {
            panic!("{p:?}");
        };
        assert_eq!(choices, &["wait", "speed_up", "cancel", "stop"]);
        assert!(
            lines.iter().any(|l| l.contains("the network needs now")),
            "{lines:?}"
        );
        let hash = lines[0]
            .rsplit('(')
            .next()
            .unwrap()
            .trim_end_matches(')')
            .to_string();
        assert!(hash.starts_with("0x"), "{lines:?}");
        (p, hash)
    };
    let choose = |c: &mut Client, p: &FromEngine, choice: &str| {
        c.answer(
            p,
            Answer::Choice {
                choice: choice.into(),
                remember: false,
            },
        )
    };
    let stuck_lines = |p: &FromEngine| match prompt(p) {
        Prompt::Stuck { lines, .. } => lines.clone(),
        other => panic!("{other:?}"),
    };
    let pay1 =
        || json!({"intent": "pay", "payer": "savings", "payees": ["vinay"], "amounts": ["0.001"]});
    let wei = |s: &Option<String>| U256::from_str(s.as_deref().unwrap()).unwrap();

    // On needs no password, only the confirm.
    let p = c.submit(json!({"intent": "preferences", "watchdog": true}));
    if let Prompt::Confirm { lines } = prompt_or_done(&p) {
        assert!(!lines[0].needs_password);
        assert!(done(c.answer(&p, Answer::Yes)).0);
    } else {
        assert!(done(p).0);
    }
    rpc(&["evm_setAutomine", "false"]);

    // Speed up. The hash is recorded before the broadcast, so it is there while stuck.
    let p = c.submit(pay1());
    let (p, first) = stuck(c, &p);
    pending_under(&first);
    assert_eq!(broadcasts(home, &first), ["original"]);
    // A declined card saves nothing, and the next prompt says it wasn't sent.
    let card = choose(c, &p, "speed_up");
    assert!(
        card_notes(&card)[0].starts_with("Speed up nonce"),
        "{card:?}"
    );
    assert_eq!(broadcasts(home, &first), ["original"]);
    let p = c.answer(&card, Answer::Cancel);
    assert!(
        stuck_lines(&p)
            .iter()
            .any(|l| l.contains("The last speed_up was not sent")),
        "{p:?}"
    );
    assert_eq!(broadcasts(home, &first), ["original"]);
    pending_under(&first);
    // Approved: saved as a speed-up, but the payment stays pending under its first hash
    // until a block says which one landed.
    let card = choose(c, &p, "speed_up");
    c.answer_only(&card, secret(KEYSTORE_PASSWORD));
    // anvil drops a transaction it can't mine, so the pool holds only the replacement.
    wait_for(&|p| p.contains("\"hash\"") && !p.contains(&first));
    assert_eq!(broadcasts(home, &first), ["original", "speed_up"]);
    pending_under(&first);
    rpc(&["evm_mine"]);
    let (ok, code, data) = done(c.recv());
    assert!(ok, "{code} {data}");
    let fast = data["txs"][0]["tx_hash"].as_str().unwrap().to_string();
    assert_ne!(fast, first);
    // Settled by the transaction that was mined: its hash and its own max fee.
    let row = last_row(home);
    assert_eq!(
        (row.0.as_str(), row.1.as_deref()),
        ("sent", Some(fast.as_str())),
        "{row:?}"
    );
    assert_eq!(wei(&row.2), max_fee_of(&fast));
    assert_eq!(wei(&row.4), wei(&Some(row.5.clone())) + wei(&row.3));
    assert_eq!(ledger_last(), ("sent".into(), Some(fast.clone())));

    // Cancel. One the node refuses (no ETH for its gas) is not kept; the next one lands,
    // and the payment is `dropped`: no value moved, the cancel's gas is the only cost.
    let vinay_before = balance(url, VINAY);
    let p = c.submit(pay1());
    let (p, first) = stuck(c, &p);
    let card = choose(c, &p, "cancel");
    assert!(card_notes(&card)[0].starts_with("Cancel nonce"), "{card:?}");
    let funds = balance(url, &payer.to_string());
    rpc(&["anvil_setBalance", &payer.to_string(), "0x1"]);
    let p = c.answer(&card, secret(KEYSTORE_PASSWORD));
    assert!(
        stuck_lines(&p)
            .iter()
            .any(|l| l.contains("The last cancel was not sent")),
        "{p:?}"
    );
    assert_eq!(broadcasts(home, &first), ["original"]);
    pending_under(&first);
    rpc(&[
        "anvil_setBalance",
        &payer.to_string(),
        &format!("{funds:#x}"),
    ]);
    let card = choose(c, &p, "cancel");
    c.answer_only(&card, secret(KEYSTORE_PASSWORD));
    wait_for(&|p| p.contains("\"hash\"") && !p.contains(&first));
    assert_eq!(broadcasts(home, &first), ["original", "cancel"]);
    pending_under(&first);
    rpc(&["evm_mine"]);
    let (ok, code, data) = done(c.recv());
    assert!(!ok && code == "not_sent", "{code} {data}");
    assert_eq!(data["txs"][0]["status"], "cancelled");
    let cancel = data["txs"][0]["tx_hash"].as_str().unwrap().to_string();
    let row = last_row(home);
    assert_eq!(
        (row.0.as_str(), row.1.as_deref()),
        ("dropped", Some(cancel.as_str())),
        "{row:?}"
    );
    assert_eq!(row.4, row.3, "a cancelled payment costs gas only: {row:?}");
    assert_eq!(ledger_last(), ("reverted".into(), Some(cancel)));
    assert_eq!(balance(url, VINAY), vinay_before);

    // Stop watching: unknown, still pending under its first hash. `speed up <first hash>`
    // then re-signs it on its own; it stays pending until mined, and reconcile settles it
    // by the hash that was mined.
    let p = c.submit(pay1());
    let (p, first) = stuck(c, &p);
    let (ok, code, _) = done(choose(c, &p, "stop"));
    assert!(!ok && code == "unknown_outcome");
    pending_under(&first);
    // `"stuck"` with one pending payment goes straight to its card (D135).
    let speed_up =
        |target: &str| json!({"intent": "tx_control", "action": "speed_up", "target": target});
    // The speed-up limit (D142): economy (2x) is under what this spike needs, so the speed-up
    // is refused before any card; a cancel is never capped. Lowering it asks no password,
    // raising it back does.
    let limit = |l: &str| json!({"intent": "preferences", "speedup_limit": l});
    let p = c.submit(limit("economy"));
    assert!(
        matches!(prompt(&p), Prompt::Confirm { lines } if !lines[0].needs_password),
        "{p:?}"
    );
    assert!(done(c.answer(&p, Answer::Yes)).0);
    let m = c.submit(speed_up("stuck"));
    let FromEngine::Done { code, message, .. } = &m else {
        panic!("{m:?}")
    };
    assert_eq!(code, "over_limit");
    assert!(
        message.contains("economy") && message.contains("cancel it"),
        "{message}"
    );
    let card = c.submit(json!({"intent": "tx_control", "action": "cancel", "target": "stuck"}));
    assert!(matches!(prompt(&card), Prompt::Approve { .. }), "{card:?}");
    assert_eq!(done(c.answer(&card, Answer::Cancel)).1, "declined");
    let p = c.submit(limit("normal"));
    assert!(
        matches!(prompt(&p), Prompt::Confirm { lines } if lines[0].needs_password),
        "{p:?}"
    );
    let p = c.answer(&p, Answer::Yes);
    assert!(matches!(prompt(&p), Prompt::Password { .. }), "{p:?}");
    assert!(done(c.answer(&p, secret(POLICY_PASSWORD))).0);
    let card = c.submit(speed_up("stuck"));
    assert_eq!(broadcasts(home, &first), ["original"]);
    let (ok, code, data) = approve(c, &card);
    assert!(ok, "{code} {data}");
    let fast = data["tx_hash"].as_str().unwrap().to_string();
    assert_eq!(broadcasts(home, &first), ["original", "speed_up"]);
    pending_under(&first);
    rpc(&["evm_mine"]);
    rpc(&["evm_setAutomine", "true"]);
    let (_, _, d) = done(c.clear_pending());
    assert_eq!(d["settled"], json!(1), "{d}");
    let row = last_row(home);
    assert_eq!(
        (row.0.as_str(), row.1.as_deref()),
        ("sent", Some(fast.as_str())),
        "{row:?}"
    );
    assert_eq!(wei(&row.2), max_fee_of(&fast));
    assert_eq!(ledger_last(), ("sent".into(), Some(fast)));
    // Nothing left to speed up.
    assert_eq!(done(c.submit(speed_up(&first))).1, "not_pending");
    assert_eq!(done(c.submit(speed_up("stuck"))).1, "not_found");

    // Several pending: `"stuck"` lists them on a mode prompt, one option per hash, and the
    // user picks one; `remember` is ignored (D135).
    let base_before = cast(&["base-fee", "--rpc-url", url]);
    rpc(&["evm_setAutomine", "false"]);
    let mut stopped = Vec::new();
    for n in 0..2 {
        let p = c.submit(pay1());
        // The second would queue behind the first: its card says so (D142).
        let notes = card_notes(&p);
        assert_eq!(
            notes
                .iter()
                .any(|l| l.contains("1 earlier transaction(s)") && l.contains("still pending")),
            n == 1,
            "{notes:?}"
        );
        let (p, hash) = stuck(c, &p);
        assert_eq!(done(choose(c, &p, "stop")).1, "unknown_outcome");
        stopped.push(hash);
    }
    let pick = c.submit(speed_up("stuck"));
    let Prompt::Mode { options, saved, .. } = prompt(&pick) else {
        panic!("{pick:?}")
    };
    let codes: Vec<&str> = options.iter().map(|o| o.code.as_str()).collect();
    assert_eq!(
        (codes, saved),
        (vec![stopped[0].as_str(), stopped[1].as_str()], &None)
    );
    assert!(
        options[0].label.contains("0.001 ETH to vinay"),
        "{options:?}"
    );
    assert_eq!(done(c.answer(&pick, Answer::Cancel)).1, "declined");
    let pick = c.submit(speed_up("stuck"));
    let card = c.answer(
        &pick,
        Answer::Choice {
            choice: stopped[1].clone(),
            remember: true,
        },
    );
    let (ok, code, data) = approve(c, &card);
    assert!(ok, "{code} {data}");
    assert_eq!(data["first_hash"], json!(stopped[1]));
    let fast = data["tx_hash"].as_str().unwrap().to_string();
    assert_eq!(broadcasts(home, &stopped[1]), ["original", "speed_up"]);
    assert_eq!(broadcasts(home, &stopped[0]), ["original"]);
    rpc(&["evm_mine"]);
    rpc(&["evm_setAutomine", "true"]);
    // Both went out at the same nonce, so the one not sped up can't be mined any more: it is
    // marked not paid, leaving nothing pending for the scenarios after this one.
    let mut m = c.clear_pending();
    while let FromEngine::Prompt { prompt: p, .. } = &m {
        let answer = match p {
            Prompt::Confirm { .. } => Answer::Yes,
            _ => secret(POLICY_PASSWORD),
        };
        m = c.answer(&m, answer);
    }
    let (_, _, d) = done(m);
    assert_eq!(d["left"], json!(0), "{d}");
    let (_, _, tx) = done(c.query(Query::Tx { hash: fast }));
    assert_eq!(tx["transaction"]["status"], "sent", "{tx}");
    // The base fee as it was, for the scenarios after this one.
    rpc(&["anvil_setNextBlockBaseFeePerGas", base_before.trim()]);
    rpc(&["evm_mine"]);
}

/// `ClearPending` runs reconcile, and so the mandate scan. Payments left from earlier
/// scenarios are left alone.
fn reconcile(c: &mut Client) {
    let mut m = c.clear_pending();
    while let FromEngine::Prompt { .. } = m {
        m = c.answer(&m, Answer::No);
    }
    assert!(done(m).0);
}

fn history_db(home: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open_with_flags(
        home.join("state/history.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
}

fn count(home: &Path, sql: &str) -> i64 {
    history_db(home).query_row(sql, [], |r| r.get(0)).unwrap()
}

/// A collected cycle's row: `(tx_id, status, tx_hash, cycle, due_at, approval_decision,
/// gas_cost_wei, nonce, amount)`.
type CycleRow = (
    String,
    String,
    String,
    i64,
    i64,
    String,
    Option<String>,
    Option<i64>,
    String,
);

fn cycles(home: &Path, mandate: u64) -> Vec<CycleRow> {
    let db = history_db(home);
    let mut q = db
        .prepare(
            "SELECT tx_id, status, tx_hash, cycle, due_at, approval_decision, gas_cost_wei, nonce,
                    amount_atomic
             FROM transactions WHERE schedule_id = ?1 ORDER BY cycle",
        )
        .unwrap();
    q.query_map([mandate as i64], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
            r.get(7)?,
            r.get(8)?,
        ))
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

fn mandate_status(home: &Path, id: u64) -> String {
    history_db(home)
        .query_row(
            "SELECT status FROM mandates WHERE mandate_id = ?1",
            [id as i64],
            |r| r.get(0),
        )
        .unwrap()
}

/// D85: recurring payments signed once and collected by the payees, from creation to
/// revocation, and how every collected cycle is logged.
fn recurring(c: &mut Client, url: &str, home: &Path, payer: Address) {
    use policy_engine::batch::{abi, mandate};
    let carol = "0x90F79bf6EB2c4f870365E785982E1f101E93b906";
    let dave = "0x15d34AAf54267DB7D7c367839AAf71A00a2C6A65";
    let payer_s = payer.to_string();
    let rpc = |args: &[&str]| {
        let mut a = vec!["rpc"];
        a.extend_from_slice(args);
        a.extend(["--rpc-url", url]);
        cast(&a)
    };
    let days = |n: u64| {
        rpc(&["evm_increaseTime", &(n * 86_400).to_string()]);
        rpc(&["evm_mine"]);
    };
    // A payee collecting from its own (anvil-unlocked) account: no key of the payer's.
    let collect = |from: &str, sig: &str, arg: &str| -> Result<String, String> {
        let out = Command::new("cast")
            .args([
                "send",
                "--unlocked",
                "--from",
                from,
                &payer_s,
                sig,
                arg,
                "--json",
                "--rpc-url",
                url,
            ])
            .output()
            .unwrap();
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).to_string());
        }
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["status"], "0x1", "{v}");
        Ok(v["transactionHash"].as_str().unwrap().to_string())
    };
    let today = mandate::today();
    let start = mandate::fmt_day(today);
    let exec = abi::mandate_executor_address();
    let rows_logged = || {
        count(
            home,
            "SELECT COUNT(*) FROM transactions WHERE schedule_id IS NOT NULL",
        )
    };

    // 1. Create: two payees, one card, one keystore password. The first time on a chain the
    // shared MandateExecutor is deployed in the same approval.
    let req = json!({"intent": "recurring", "payer": "savings", "payees": [carol, dave],
        "amounts": ["0.001", "0.002"], "starts": [start, start], "every": ["week", "day"],
        "counts": [4, 3], "caps": ["0.001", "0.002"]});
    let p = c.submit(req);
    let notes = card_notes(&p);
    assert!(
        notes
            .iter()
            .any(|n| n.contains("deploys the shared MandateExecutor")),
        "{notes:?}"
    );
    assert!(notes.iter().any(|n| n.contains("EIP-7702")), "{notes:?}");
    assert!(
        notes.iter().any(|n| n.contains("weekly, 4 time(s)")),
        "{notes:?}"
    );
    let (ok, code, data) = approve(c, &p);
    assert!(ok, "{code} {data}");
    let setup = data["tx_hash"].as_str().unwrap().to_string();
    let ids: Vec<u64> = data["mandates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["mandateId"].as_u64().unwrap())
        .collect();
    assert_eq!(ids, vec![1, 2]);
    assert_eq!(
        cast(&["code", &payer_s, "--rpc-url", url]),
        format!("0xef0100{}", alloy_primitives::hex::encode(exec))
    );
    assert_eq!(
        count(
            home,
            "SELECT COUNT(*) FROM mandates WHERE status = 'active' AND request_sha256 IS NOT NULL"
        ),
        2
    );
    assert_eq!(
        count(
            home,
            "SELECT COUNT(*) FROM mandate_events WHERE kind = 'created'"
        ),
        2
    );
    assert_eq!(broadcasts(home, &setup), vec!["original"]);
    // Nothing is paid yet, so nothing is logged as paid.
    assert_eq!(rows_logged(), 0);
    let (_, _, list) = done(c.query(Query::Mandates));
    let list = list["mandates"].as_array().unwrap().clone();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["paid"], 0);
    // Cycle 0 is due today.
    assert_eq!(list[0]["collectable_now"], 1);
    assert_eq!(list[0]["next_due"], json!(start));

    // Only a mandate's payee can collect it.
    assert!(collect(dave, "collect(uint256)", "1").is_err());

    // 2. The first collect: one history row and one ledger entry, linked.
    let hash = collect(carol, "collect(uint256)", "1").unwrap();
    reconcile(c);
    let rows = cycles(home, 1);
    assert_eq!(rows.len(), 1);
    let (tx_id, status, h, cycle, due, decision, gas, nonce, amount) = rows[0].clone();
    assert_eq!(
        (
            status.as_str(),
            h.as_str(),
            cycle,
            due,
            decision.as_str(),
            gas,
            nonce,
            amount.as_str()
        ),
        (
            "sent",
            hash.as_str(),
            0,
            today * 86_400,
            "auto",
            None,
            None,
            "1000000000000000"
        )
    );
    let entry = ledger(home)
        .into_iter()
        .find(|e| e["historyId"] == json!(tx_id))
        .expect("a ledger entry for the cycle");
    assert_eq!(entry["txHash"], json!(hash));
    assert_eq!(entry["status"], "sent");
    assert_eq!(entry["timestamp"], json!(today * 86_400));
    let (_, _, tx) = done(c.query(Query::Tx { hash: hash.clone() }));
    assert_eq!(tx["transaction"]["cycle"], "1/4");
    assert!(
        tx["transaction"]["mandate"]
            .as_str()
            .unwrap()
            .ends_with(" #1")
    );
    let (_, _, logged) = done(c.query(log(None)));
    assert!(
        logged
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["cycle"] == "1/4")
    );

    // 3. Reading the same logs again, from before the setup, logs nothing twice.
    let entries = ledger(home).len();
    {
        let db = rusqlite::Connection::open(home.join("state/history.db")).unwrap();
        db.execute(
            "UPDATE meta SET value = '0' WHERE key LIKE 'mandate_scan:%'",
            [],
        )
        .unwrap();
    }
    reconcile(c);
    assert_eq!(rows_logged(), 1);
    assert_eq!(ledger(home).len(), entries);
    assert_eq!(count(home, "SELECT COUNT(*) FROM mandate_events"), 2);

    // 4. Catch-up: two weeks later carol takes two cycles in one call, dave his three days.
    days(14);
    let both = collect(carol, "collectMany(uint256[])", "[1]").unwrap();
    collect(dave, "collect(uint256)", "2").unwrap();
    reconcile(c);
    let rows = cycles(home, 1);
    assert_eq!(rows.iter().map(|r| r.3).collect::<Vec<_>>(), vec![0, 1, 2]);
    assert_eq!(
        (rows[1].2.as_str(), rows[2].2.as_str()),
        (both.as_str(), both.as_str())
    );
    let (_, _, tx) = done(c.query(Query::Tx { hash: both.clone() }));
    assert_eq!(tx["same_transaction"].as_array().unwrap().len(), 1);
    // Each cycle is in the ledger at its own due date, not at the day it was collected.
    let dated: Vec<Value> = cycles(home, 2)
        .iter()
        .map(|r| {
            ledger(home)
                .into_iter()
                .find(|e| e["historyId"] == json!(r.0))
                .unwrap()["timestamp"]
                .clone()
        })
        .collect();
    assert_eq!(
        dated,
        (0..3)
            .map(|d| json!((today + d) * 86_400))
            .collect::<Vec<_>>()
    );

    // 5. Headroom: a mandate's uncollected cycles count toward its payee's weekly cap, so a
    // payment that fits alone is over the cap next to them. This one goes in as a plain
    // self-call: the wallet already runs the MandateExecutor.
    let left = |c: &mut Client| {
        let (_, _, caps) = done(c.query(Query::Caps));
        let v = caps["payees"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "vinay")
            .unwrap()
            .clone();
        policy_engine::input::eth(v["weekly_left_eth"].as_str().unwrap()).unwrap()
    };
    let before = left(c);
    let part = before / U256::from(4u64);
    let part_eth = policy_engine::input::fmt_eth(part);
    c.auto_mode = false;
    let p = c.submit(json!({"intent": "recurring", "payer": "savings", "payees": ["vinay"],
        "amounts": [part_eth], "starts": [start], "every": ["week"], "counts": [2], "caps": [part_eth]}));
    // How the schedule is paid is asked too, nothing saved yet (D123).
    let Prompt::Mode { options, saved, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    let codes: Vec<&str> = options.iter().map(|o| o.code.as_str()).collect();
    assert_eq!((codes, saved), (vec!["7702", "batch_payer"], &None));
    let choice = "7702".into();
    let p = c.answer(
        &p,
        Answer::Choice {
            choice,
            remember: false,
        },
    );
    c.auto_mode = true;
    let notes = card_notes(&p);
    assert!(!notes.iter().any(|n| n.contains("EIP-7702")), "{notes:?}");
    let (ok, code, data) = approve(c, &p);
    assert!(ok, "{code} {data}");
    // Both cycles fall within a week of now (the chain is two weeks ahead of the clock).
    let after = left(c);
    assert_eq!(after, before - part * U256::from(2u64));
    let fits_alone = policy_engine::input::fmt_eth(before - part);
    let p = c.submit(pay(&fits_alone));
    assert!(matches!(prompt(&p), Prompt::Password { .. }), "{p:?}");
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");

    // 6. Lifecycle, each on a card: pause, a paused mandate pays nothing, resume skips what
    // fell due meanwhile, cancel, then revoke everything.
    // A payee's address names its one active mandate: straight to the card (D135).
    let pause = c.mandate("pause", &[carol]);
    let (ok, code, data) = approve(c, &pause);
    assert!(ok, "{code} {data}");
    let paused = data["tx_hashes"][0].as_str().unwrap().to_string();
    assert_eq!(data["mandates"][0]["status"], "paused", "{data}");
    assert_eq!(broadcasts(home, &paused), vec!["original"]);
    assert_eq!(mandate_status(home, 1), "paused");
    // Cycle 3 falls due a week later; a day after that it is in the past, so resume skips it.
    days(8);
    assert!(collect(carol, "collect(uint256)", "1").is_err());
    // Nothing paused to pause again; resume by its id.
    assert_eq!(done(c.mandate("pause", &[carol])).1, "not_found");
    assert_eq!(done(c.mandate("pause", &["#1"])).1, "bad_request");
    let p = c.mandate("resume", &["#1"]);
    assert!(approve(c, &p).0);
    assert_eq!(mandate_status(home, 1), "active");
    assert!(collect(carol, "collect(uint256)", "1").is_err());
    reconcile(c);
    assert_eq!(cycles(home, 1).len(), 3);
    assert_eq!(done(c.mandate("pause", &["#9"])).1, "not_found");
    assert_eq!(done(c.mandate("pause", &["nobody"])).1, "not_found");
    // A second mandate to dave: naming dave now means two, so the user picks one or all.
    let p = c.submit(json!({"intent": "recurring", "payer": "savings", "payees": [dave],
        "amounts": ["0.001"], "starts": [start], "every": ["day"], "counts": [2], "caps": ["0.001"]}));
    let (ok, code, data) = approve(c, &p);
    assert!(ok, "{code} {data}");
    let fourth = data["mandates"][0]["mandateId"].as_u64().unwrap();
    let p = c.mandate("cancel", &[dave]);
    let Prompt::Mode { options, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    let codes: Vec<&str> = options.iter().map(|o| o.code.as_str()).collect();
    assert_eq!(codes, ["#2", &format!("#{fourth}"), "all"]);
    assert!(options[0].label.contains("0.002 ETH daily"), "{options:?}");
    let all = Answer::Choice {
        choice: "all".into(),
        remember: false,
    };
    let p = c.answer(&p, all);
    // One card for both, one transaction each.
    let notes = card_notes(&p);
    assert!(
        notes.iter().any(|n| n.starts_with("Cancel mandate 2")),
        "{notes:?}"
    );
    assert!(
        notes
            .iter()
            .any(|n| n.starts_with(&format!("Cancel mandate {fourth}"))),
        "{notes:?}"
    );
    let (ok, code, data) = approve(c, &p);
    assert!(ok, "{code} {data}");
    assert_eq!(data["tx_hashes"].as_array().unwrap().len(), 2, "{data}");
    assert_eq!(mandate_status(home, 2), "cancelled");
    assert_eq!(mandate_status(home, fourth), "cancelled");
    let p = c.submit(json!({"intent": "mandate", "payer": "savings", "action": "revoke"}));
    let (ok, code, data) = approve(c, &p);
    assert!(ok, "{code} {data}");
    assert_eq!(cast(&["code", &payer_s, "--rpc-url", url]), "0x");
    assert_eq!(
        count(
            home,
            "SELECT COUNT(*) FROM mandates WHERE status != 'revoked'"
        ),
        0
    );
    assert_eq!(
        count(
            home,
            "SELECT COUNT(*) FROM mandate_events WHERE kind IN ('paused','resumed')"
        ),
        2
    );
    // A plain account again: a call to it runs no code and moves nothing.
    let held = balance(url, &payer_s);
    let _ = collect(carol, "collect(uint256)", "1");
    assert_eq!(balance(url, &payer_s), held);

    // 7. Collected cycles are never pending: the payer signed nothing for them.
    let (_, _, pending) = done(c.query(Query::Pending));
    assert!(
        pending
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r.get("mandate").is_none())
    );
    assert_eq!(
        count(
            home,
            "SELECT COUNT(*) FROM transactions WHERE schedule_id IS NOT NULL AND status != 'sent'"
        ),
        0
    );

    // 8. A wallet delegated to someone else's code is refused, not taken over.
    rpc(&[
        "anvil_setCode",
        &payer_s,
        "0xef01001234567890123456789012345678901234567890",
    ]);
    let p = c.submit(json!({"intent": "recurring", "payer": "savings", "payees": [carol],
        "amounts": ["0.001"], "starts": [start], "every": ["week"], "counts": [1], "caps": ["0.001"]}));
    assert_eq!(done(p).1, "unsupported");
    rpc(&["anvil_setCode", &payer_s, "0x"]);
}

/// D87 and D88: recurring payments paid from a deposit by the engine's executor key, on the
/// same wallet as the 7702 ones (their ids can't clash). Nobody approves a cycle; each is
/// logged once; a short deposit is reported, not skipped; the executor can be replaced.
fn autopay(c: &mut Client, url: &str, home: &Path, payer: Address) {
    use policy_engine::batch::mandate;
    let carol = "0x90F79bf6EB2c4f870365E785982E1f101E93b906";
    let dave = "0x15d34AAf54267DB7D7c367839AAf71A00a2C6A65";
    let (a, b) = (1_000_001u64, 1_000_002u64);
    let rpc = |args: &[&str]| {
        let mut v = vec!["rpc"];
        v.extend_from_slice(args);
        v.extend(["--rpc-url", url]);
        cast(&v)
    };
    let days = |n: u64| {
        rpc(&["evm_increaseTime", &(n * 86_400).to_string()]);
        rpc(&["evm_mine"]);
    };
    // The chain runs ahead of the clock after the 7702 scenario: start on its day.
    let chain_day = cast(&["block", "latest", "--field", "timestamp", "--rpc-url", url])
        .trim()
        .parse::<i64>()
        .unwrap()
        / 86_400;
    let start = mandate::fmt_day(chain_day);
    let runs = || {
        count(
            home,
            "SELECT COUNT(*) FROM mandate_events WHERE kind = 'run'",
        )
    };

    // 1. One card: deploy the RecurringPayer with both mandates and a deposit for two cycles
    // each, and fund the executor's gas. A payee with code is refused first.
    let p = c.submit(json!({"intent": "recurring", "payer": "savings", "payees": [carol, dave],
        "amounts": ["0.001", "0.002"], "starts": [start, start], "every": ["day", "week"],
        "counts": [3, 3], "caps": ["0.001", "0.002"], "method": "batch_payer", "deposit_cycles": 2}));
    let notes = card_notes(&p);
    for want in [
        "executor key",
        "Deposit: 0.006 ETH now, 4 of the 6",
        "deploys your RecurringPayer",
        "Speed (pick on this card)",
    ] {
        assert!(notes.iter().any(|n| n.contains(want)), "{want}: {notes:?}");
    }
    // The card offers a speed (D139); the user picks Express on it.
    assert!(
        matches!(prompt(&p), Prompt::Approve { card, .. } if card.speed.as_deref() == Some("normal"))
    );
    let (ok, code, data) = done(c.answer(
        &p,
        Answer::Approve {
            secret: KEYSTORE_PASSWORD.into(),
            tags: vec![],
            speed: Some("express".into()),
        },
    ));
    assert!(ok, "{code} {data}");
    assert_eq!(data["speed"], "express");
    assert_eq!(
        count(
            home,
            "SELECT COUNT(*) FROM meta WHERE key LIKE 'rp_speed:%' AND value = 'express'"
        ),
        2
    );
    let contract = data["contract"].as_str().unwrap().to_string();
    let exec = data["executor"].as_str().unwrap().to_string();
    let ids: Vec<u64> = data["mandates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["mandateId"].as_u64().unwrap())
        .collect();
    assert_eq!(ids, vec![a, b]);
    let owner = cast(&["call", &contract, "owner()(address)", "--rpc-url", url]);
    assert_eq!(owner.trim().parse::<Address>().unwrap(), payer);
    assert_eq!(
        balance(url, &contract),
        U256::from(6_000_000_000_000_000u64)
    );
    assert!(balance(url, &exec) > U256::ZERO);
    assert_eq!(
        count(
            home,
            "SELECT COUNT(*) FROM mandates WHERE contract_address IS NOT NULL"
        ),
        2
    );
    assert_eq!(
        count(
            home,
            "SELECT COUNT(*) FROM mandate_events WHERE kind = 'deposit'"
        ),
        1
    );

    // 2. The first reconcile runs both first cycles with the executor key: no prompt.
    reconcile(c);
    assert_eq!((cycles(home, a).len(), cycles(home, b).len()), (1, 1));
    let row = &cycles(home, a)[0];
    assert_eq!(
        (row.5.as_str(), row.6.as_deref(), row.7),
        ("auto", None, None)
    );
    let from = cast(&["tx", &row.2, "from", "--rpc-url", url]);
    assert_eq!(from.trim().to_lowercase(), exec.to_lowercase());
    assert_eq!(runs(), 1);
    // Nothing more is due: no run, no row.
    reconcile(c);
    assert_eq!((cycles(home, a).len(), runs()), (1, 1));

    // 3. Daily cycles keep coming; the deposit is one pool, so carol's third is paid too.
    days(1);
    reconcile(c);
    days(1);
    reconcile(c);
    assert_eq!(cycles(home, a).len(), 3);
    assert_eq!(runs(), 3);

    // 4. A week on dave's 0.002 finds 0.001 left: reported unpaid once, not every tick.
    days(5);
    reconcile(c);
    reconcile(c);
    assert_eq!(cycles(home, b).len(), 1);
    assert_eq!(
        count(
            home,
            "SELECT COUNT(*) FROM mandate_events WHERE kind = 'unpaid'"
        ),
        1
    );
    assert_eq!(runs(), 4);
    let (_, _, list) = done(c.query(Query::Mandates));
    let warnings = list["deposits"][0]["warnings"].to_string();
    assert!(warnings.contains("the deposit holds"), "{list}");

    // 5. A top-up on a card, and the next run pays it.
    let p = c.submit(
        json!({"intent": "deposit", "payer": "savings", "action": "fund", "deposit": "0.01"}),
    );
    assert!(approve(c, &p).0);
    reconcile(c);
    assert_eq!(cycles(home, b).len(), 2);

    // 6. Pause goes to the contract; a paused mandate isn't run.
    let p = c.mandate("pause", &[&format!("#{b}")]);
    assert!(approve(c, &p).0);
    assert_eq!(mandate_status(home, b), "paused");
    days(7);
    reconcile(c);
    assert_eq!(cycles(home, b).len(), 2);

    // 7. A new executor key: the old one can't run any more, its gas moves over, and the
    // new one pays the cycle missed while paused once it resumes.
    let p = c.submit(json!({"intent": "deposit", "payer": "savings", "action": "rotate"}));
    let (ok, code, data) = approve(c, &p);
    assert!(ok, "{code} {data}");
    let new_exec = data["executor"].as_str().unwrap().to_string();
    assert_ne!(new_exec.to_lowercase(), exec.to_lowercase());
    assert!(balance(url, &exec) < U256::from(100_000_000_000_000u64));
    let p = c.submit(
        json!({"intent": "mandate", "payer": "savings", "action": "resume",
        "mandates": [format!("#{b}")], "pay_missed": true}),
    );
    assert!(approve(c, &p).0);
    reconcile(c);
    let rows = cycles(home, b);
    assert_eq!(rows.len(), 3);
    let from = cast(&["tx", &rows[2].2, "from", "--rpc-url", url]);
    assert_eq!(from.trim().to_lowercase(), new_exec.to_lowercase());

    // 8. Everything back: the deposit and the executor's gas money.
    let p = c.submit(
        json!({"intent": "deposit", "payer": "savings", "action": "withdraw",
        "amount": "all", "sweep_gas": true}),
    );
    let (ok, code, data) = approve(c, &p);
    assert!(ok, "{code} {data}");
    assert_eq!(balance(url, &contract), U256::ZERO);
    assert!(balance(url, &new_exec) < U256::from(100_000_000_000_000u64));
    assert_eq!(
        count(
            home,
            "SELECT COUNT(*) FROM mandate_events WHERE kind = 'withdraw'"
        ),
        1
    );
    // Payer-signed or not, no deposit-paid cycle is ever pending.
    assert_eq!(
        count(
            home,
            "SELECT COUNT(*) FROM transactions WHERE schedule_id IS NOT NULL AND status != 'sent'"
        ),
        0
    );
}
