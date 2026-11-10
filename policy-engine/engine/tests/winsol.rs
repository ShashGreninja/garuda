//! f030204. The engine's half of the WinSol protocol, end to end against `anvil`.
//!
//! A fake bridge stands in for `winsol-bridge` and the extension: it accepts the engine's
//! `hello`, reads `approval.request`, signs the unsigned transactions with a local key and
//! answers `approval.result`. The engine then has to check each signature and publish with
//! `cast publish`, which is the part that cannot be unit tested.
//!
//! One test runs the scenarios in order, because they share a chain and a spool and cargo
//! runs the tests in this file in parallel threads otherwise.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use alloy_primitives::{Address, U256, keccak256};
use k256::ecdsa::SigningKey;
use policy_engine::store::{Data, Payee, Payer, Store};
use policy_engine::types::Network;
use policy_engine::winsol::conn::Conn;
use policy_engine::winsol::flow::{self, Ctx};
use rlp::RlpStream;
use serde_json::{Value, json};

const TOKEN: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
const ALICE: Address = Address::new([0xaa; 20]);
const OTHER: &str = "00000000000000000000000000000000000000bb";

struct Anvil {
    child: Child,
    net: Network,
}

impl Drop for Anvil {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("binding an ephemeral port")
        .local_addr()
        .expect("local address")
        .port()
}

fn start_anvil() -> Anvil {
    let port = free_port();
    let child = Command::new("anvil")
        .args(["--port", &port.to_string(), "--silent"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("starting anvil. Is Foundry installed and on PATH?");
    let rpc_url = format!("http://127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !Command::new("cast")
        .args(["chain-id", "--rpc-url", &rpc_url])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        assert!(Instant::now() < deadline, "anvil did not start");
        thread::sleep(Duration::from_millis(100));
    }
    Anvil {
        child,
        net: Network {
            name: "anvil",
            chain_id: 31_337,
            rpc_url,
        },
    }
}

fn address_of(key: &SigningKey) -> Address {
    let point = key.verifying_key().to_encoded_point(false);
    Address::from_slice(&keccak256(&point.as_bytes()[1..])[12..])
}

fn fund(net: &Network, who: Address, whole_eth: u64) {
    let wei = U256::from(whole_eth) * U256::from(10u64).pow(U256::from(18u64));
    let out = Command::new("cast")
        .args([
            "rpc",
            "--rpc-url",
            &net.rpc_url,
            "anvil_setBalance",
            &who.to_string(),
            &format!("{wei:#x}"),
        ])
        .output()
        .expect("cast rpc");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn balance(net: &Network, who: Address) -> U256 {
    let out = Command::new("cast")
        .args(["balance", &who.to_string(), "--rpc-url", &net.rpc_url])
        .output()
        .expect("cast balance");
    assert!(out.status.success());
    U256::from_str_radix(String::from_utf8_lossy(&out.stdout).trim(), 10).unwrap()
}

fn unhex(text: &str) -> Vec<u8> {
    let hex = text.trim().trim_start_matches("0x");
    alloy_primitives::hex::decode(hex).expect("hex")
}

/// Signs the unsigned transaction the engine sent, the way WinSol's vault does: a plain
/// EIP-1559 signature over `keccak256(0x02 || rlp(nine fields))`.
fn sign(unsigned: &str, key: &SigningKey) -> String {
    let raw = unhex(unsigned);
    let hash = keccak256(&raw);
    let (sig, id) = key.sign_prehash_recoverable(hash.as_slice()).unwrap();
    let rlp = rlp::Rlp::new(&raw[1..]);
    let mut stream = RlpStream::new_list(12);
    for i in 0..9 {
        stream.append_raw(rlp.at(i).unwrap().as_raw(), 1);
    }
    stream.append(&u64::from(id.to_byte()));
    stream.append(&sig.r().to_bytes().to_vec());
    stream.append(&sig.s().to_bytes().to_vec());
    let mut out = vec![0x02u8];
    out.extend_from_slice(&stream.out());
    format!("0x{}", alloy_primitives::hex::encode(&out))
}

#[derive(Clone, Copy, PartialEq)]
enum Answer {
    Approve,
    Reject,
    /// Sign, but a different payee than the one approved.
    Tamper,
}

struct Plan {
    answer: Answer,
    password: Option<String>,
}

/// The fake bridge + extension. It services one connection until the engine closes it and
/// sends every message it saw down `tx`, after the connection is over.
fn fake_extension(listener: UnixListener, key: SigningKey, plan: Plan, tx: mpsc::Sender<Value>) {
    thread::spawn(move || {
        let (stream, _) = listener.accept().expect("the engine connects");
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let mut next = 0;
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let hello: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["role"], "engine");
        assert_eq!(hello["token"], TOKEN);
        assert_eq!(hello["v"], 1);
        next += 1;
        writeln!(
            writer,
            "{}",
            json!({"type": "hello.ok", "id": format!("b-{next}"), "re": hello["id"], "v": 1})
        )
        .unwrap();

        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 {
                return;
            }
            let msg: Value = serde_json::from_str(&line).unwrap();
            tx.send(msg.clone()).unwrap();
            match msg["type"].as_str().unwrap() {
                "password.request" => {
                    next += 1;
                    writeln!(
                        writer,
                        "{}",
                        json!({"type": "password.result", "id": format!("b-{next}"),
                               "re": msg["id"], "request": msg["request"],
                               "password": plan.password.clone().unwrap()})
                    )
                    .unwrap();
                }
                "approval.request" => {
                    next += 1;
                    let signed: Vec<Value> = msg["txs"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|t| {
                            let unsigned = t["unsigned"].as_str().unwrap();
                            let raw = match plan.answer {
                                Answer::Tamper => sign(
                                    &unsigned.replace(
                                        &alloy_primitives::hex::encode(ALICE.as_slice()),
                                        OTHER,
                                    ),
                                    &key,
                                ),
                                _ => sign(unsigned, &key),
                            };
                            json!({"tx": t["tx"], "raw": raw})
                        })
                        .collect();
                    let reject = plan.answer == Answer::Reject;
                    writeln!(
                        writer,
                        "{}",
                        json!({"type": "approval.result", "id": format!("b-{next}"), "re": msg["id"],
                               "request": msg["request"],
                               "decision": if reject { "reject" } else { "approve" },
                               "signed": if reject { vec![] } else { signed }})
                    )
                    .unwrap();
                }
                _ => {}
            }
        }
    });
}

struct Env {
    root: PathBuf,
    home: PathBuf,
    store: PathBuf,
    db: PathBuf,
    spool: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("pe-winsol-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("winsol");
        for d in ["inbox", "processing", "done", "rejected"] {
            std::fs::create_dir_all(root.join("spool").join(d)).unwrap();
        }
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("engine.token"), TOKEN).unwrap();
        Env {
            store: root.join("store.json"),
            db: root.join("policy-engine.db"),
            spool: root.join("spool"),
            root,
            home,
        }
    }

    fn seed(&self, payer: Address, alice: Payee, password: Option<&str>) {
        let mut store = Store::open(&self.store).unwrap();
        store.data = Data {
            password_hash: password.map(|p| policy_engine::password::hash(p).unwrap()),
            payers: vec![Payer {
                name: "savings".into(),
                address: payer,
                account: "winsol-demo".into(),
            }],
            payees: vec![alice],
            ..Default::default()
        };
        store.save().unwrap();
    }

    fn submit(&self, id: &str, payee: &str, amount: &str) {
        std::fs::write(
            self.spool.join("inbox").join(format!("{id}.json")),
            json!({"intent": "pay", "payer": "savings", "payees": [payee], "amounts": [amount]})
                .to_string(),
        )
        .unwrap();
    }

    fn ctx<'a>(&'a self, net: &'a Network) -> Ctx<'a> {
        Ctx {
            net,
            spool: &self.spool,
            store_path: &self.store,
            db_path: &self.db,
        }
    }

    fn filed(&self, folder: &str) -> usize {
        std::fs::read_dir(self.spool.join(folder)).unwrap().count()
    }

    fn ledger(&self) -> Vec<(String, Option<String>)> {
        let store = Store::open(&self.store).unwrap();
        store
            .data
            .ledger
            .iter()
            .map(|e| (format!("{:?}", e.status), e.tx_hash.clone()))
            .collect()
    }
}

/// Submits `request`, serves the engine's connection and returns every message it sent.
fn scenario(env: &Env, net: &Network, key: &SigningKey, request: &str, plan: Plan) -> Vec<Value> {
    let socket = env.home.join("engine.sock");
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).unwrap();
    let (tx, rx) = mpsc::channel();
    fake_extension(listener, key.clone(), plan, tx);
    let mut conn = Conn::open(&env.home).expect("the engine handshake");
    let mut pending: VecDeque<String> = VecDeque::new();
    flow::review(&mut conn, &env.ctx(net), request, &mut pending);
    // Closing the engine side ends the fake extension's read loop.
    drop(conn);
    // The sender lives in the thread, which ends on that EOF.
    thread::sleep(Duration::from_millis(50));
    rx.try_iter().collect()
}

fn alice(cap: Option<u64>) -> Payee {
    Payee {
        name: "alice".into(),
        address: ALICE,
        tx_cap_wei: cap.map(U256::from),
        weekly_cap_wei: None,
    }
}

fn eth(text: &str) -> U256 {
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    let frac = format!("{frac:0<18}");
    U256::from_str_radix(whole, 10).unwrap() * U256::from(10u64).pow(U256::from(18u64))
        + U256::from_str_radix(&frac, 10).unwrap()
}

#[test]
fn winsol_dialogue() {
    // A local key stands in for the vault; the engine never sees it.
    let key = SigningKey::from_slice(&[7u8; 32]).unwrap();
    let payer = address_of(&key);
    let anvil = start_anvil();
    let net = &anvil.net;
    fund(net, payer, 10);

    // 1. Approved: the engine publishes the exact transaction the extension signed.
    let env = Env::new("approve");
    env.seed(payer, alice(None), None);
    env.submit("req-ok", "alice", "0.01");
    let seen = scenario(
        &env,
        net,
        &key,
        "req-ok",
        Plan {
            answer: Answer::Approve,
            password: None,
        },
    );
    let sent: Vec<&Value> = seen.iter().filter(|m| m["type"] == "tx.result").collect();
    assert_eq!(sent.len(), 1, "{seen:?}");
    assert_eq!(sent[0]["status"], "sent", "{seen:?}");
    assert!(sent[0]["hash"].as_str().unwrap().starts_with("0x"));
    assert_eq!(balance(net, ALICE), eth("0.01"), "{seen:?}");
    assert_eq!(env.filed("done"), 1);
    assert!(env.ledger()[0].0.contains("Sent"), "{:?}", env.ledger());

    // 2. Rejected: nothing is published and the request is filed away.
    let env = Env::new("reject");
    env.seed(payer, alice(None), None);
    env.submit("req-no", "alice", "0.02");
    let seen = scenario(
        &env,
        net,
        &key,
        "req-no",
        Plan {
            answer: Answer::Reject,
            password: None,
        },
    );
    assert!(
        seen.iter()
            .any(|m| m["type"] == "request.error" && m["code"] == "rejected"),
        "{seen:?}"
    );
    assert_eq!(balance(net, ALICE), eth("0.01"));
    assert_eq!(env.filed("rejected"), 1);
    assert!(env.ledger().is_empty());

    // 3. A signature over another payee is refused, byte for byte.
    let env = Env::new("tamper");
    env.seed(payer, alice(None), None);
    env.submit("req-bad", "alice", "0.03");
    let seen = scenario(
        &env,
        net,
        &key,
        "req-bad",
        Plan {
            answer: Answer::Tamper,
            password: None,
        },
    );
    assert!(
        seen.iter()
            .any(|m| m["type"] == "request.error" && m["code"] == "signature_mismatch"),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .all(|m| m["type"] != "tx.result" || m["status"] == "failed"),
        "{seen:?}"
    );
    assert_eq!(balance(net, ALICE), eth("0.01"));

    // 4. Over the payee's cap: the policy password is asked for before the approval.
    let env = Env::new("password");
    env.seed(
        payer,
        alice(Some(5_000_000_000_000_000)),
        Some("correct horse"),
    );
    env.submit("req-cap", "alice", "0.01");
    let seen = scenario(
        &env,
        net,
        &key,
        "req-cap",
        Plan {
            answer: Answer::Approve,
            password: Some("correct horse".into()),
        },
    );
    let asked = seen
        .iter()
        .position(|m| m["type"] == "password.request")
        .expect("a password prompt");
    let approved = seen
        .iter()
        .position(|m| m["type"] == "approval.request")
        .expect("an approval");
    assert!(asked < approved, "the password comes first: {seen:?}");
    assert!(
        seen.iter()
            .any(|m| m["type"] == "tx.result" && m["status"] == "sent"),
        "{seen:?}"
    );
    assert_eq!(
        balance(net, ALICE),
        eth("0.02"),
        "the second payment went through"
    );
    let approval = &seen[approved];
    assert_eq!(approval["txs"][0]["payments"][0]["overridden"], true);
    assert_eq!(approval["txs"][0]["payments"][0]["untrusted_source"], true);
}

#[test]
fn an_unknown_name_is_refused_before_any_signature() {
    let key = SigningKey::from_slice(&[7u8; 32]).unwrap();
    let payer = address_of(&key);
    let anvil = start_anvil();
    let env = Env::new("unknown");
    env.seed(payer, alice(None), None);
    env.submit("req-name", "bob", "0.01");
    let seen = scenario(
        &env,
        &anvil.net,
        &key,
        "req-name",
        Plan {
            answer: Answer::Approve,
            password: None,
        },
    );
    assert!(
        seen.iter()
            .any(|m| m["type"] == "request.error" && m["code"] == "unknown_payee"),
        "{seen:?}"
    );
    assert!(
        seen.iter().all(|m| m["type"] != "approval.request"),
        "nothing to approve: {seen:?}"
    );
    assert_eq!(env.filed("rejected"), 1);
}
