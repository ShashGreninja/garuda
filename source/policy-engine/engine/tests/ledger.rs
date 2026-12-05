//! tier: integration
//! blocks: PE-DAEMON, PE-SEND
//!
//! A Ledger wallet end to end (D227) against Ledger's emulator, Speculos, running the real
//! Ethereum app: added with its address shown on the device, then a payment the device signs,
//! mined on `anvil`; a locked Ledger wallet pays nothing. Runs only when `POLICY_LEDGER_TCP`
//! names the emulator's APDU port on this machine (`reference/TESTING.md`); Speculos must be seeded
//! with anvil's test mnemonic and run an automation that approves.
//!
//! Its own binary, so it owns `HOME` and the anvil it starts.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::time::{Duration, Instant};

use alloy_primitives::{Address, U256};
use engine_proto::{Answer, FromEngine, Prompt, ToEngine};
use policy_engine::types::Network;
use policy_engine::{daemon, store};
use serde_json::{Value, json};

const POLICY_PASSWORD: &str = "policy-pass-1";
/// anvil's dev account 1: an address that only receives.
const KABIR: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";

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

fn start_anvil() -> Option<(Anvil, String)> {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let child = match Command::new("anvil")
        .args(["--port", &port.to_string(), "--silent"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => {
            assert!(
                std::env::var("TEST_REQUIRE_TOOLS").as_deref() != Ok("1"),
                "anvil is missing"
            );
            eprintln!("anvil not found: the Ledger test was not run");
            return None;
        }
    };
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
    Some((Anvil(child), url))
}

fn eth(url: &str, who: &str) -> U256 {
    U256::from_str(&cast(&["balance", who, "--rpc-url", url])).unwrap()
}

struct Client {
    r: BufReader<UnixStream>,
    w: UnixStream,
    n: u32,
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
        s.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
        Client {
            r: BufReader::new(s.try_clone().unwrap()),
            w: s,
            n: 0,
        }
    }

    fn id(&mut self) -> String {
        self.n += 1;
        format!("u{}", self.n)
    }

    fn recv(&mut self) -> FromEngine {
        let mut line = String::new();
        self.r.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"))
    }

    fn submit(&mut self, mut request: Value) -> FromEngine {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        request["requested_at"] = json!(now);
        let id = self.id();
        self.w
            .write_all(&engine_proto::line(&ToEngine::Submit {
                id,
                request,
                attachments: vec![],
            }))
            .unwrap();
        self.recv()
    }

    fn answer(&mut self, p: &FromEngine, answer: Answer) -> FromEngine {
        let FromEngine::Prompt { id: re, .. } = p else {
            panic!("expected a prompt, got {p:?}");
        };
        let id = self.id();
        let re = re.clone();
        self.w
            .write_all(&engine_proto::line(&ToEngine::Answer { id, re, answer }))
            .unwrap();
        self.recv()
    }
}

fn prompt(m: &FromEngine) -> &Prompt {
    match m {
        FromEngine::Prompt { prompt, .. } => prompt,
        other => panic!("expected a prompt, got {other:?}"),
    }
}

fn done(m: FromEngine) -> (bool, String, Value, String) {
    match m {
        FromEngine::Done {
            ok,
            code,
            data,
            message,
            ..
        } => (ok, code, data, message),
        other => panic!("expected done, got {other:?}"),
    }
}

/// anvil's test mnemonic's first account: what the emulator's Ledger holds at m/44'/60'/0'/0/0.
const LEDGER_ADDRESS: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";

// regression: D227
#[test]
fn a_ledger_wallet_is_added_and_pays_with_the_device() {
    if std::env::var("POLICY_LEDGER_TCP").is_err() {
        eprintln!("POLICY_LEDGER_TCP isn't set: the Ledger emulator test was not run");
        return;
    }
    // The device on its own: its first account is the mnemonic's.
    let mut dev = daemon::ledger::open().unwrap();
    let got = daemon::ledger::address(dev.as_mut(), daemon::ledger::DEFAULT_PATH, false).unwrap();
    assert_eq!(got, Address::from_str(LEDGER_ADDRESS).unwrap());
    drop(dev);

    let home = TempDir(std::env::temp_dir().join(format!("pe-ledger-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&home.0);
    std::fs::create_dir_all(&home.0).unwrap();
    // SAFETY: the only test in this binary; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("HOME", &home.0) };
    let Some((_anvil, url)) = start_anvil() else {
        return;
    };
    let store_path = home.0.join("state/store.json");
    {
        let mut s = store::Store::open(&store_path).unwrap();
        s.data.password_hash =
            Some(policy_engine::password::hash(&store_path, POLICY_PASSWORD).unwrap());
        s.data.pipeline_reads = true;
        s.data.watchdog_off = true;
        s.save().unwrap();
    }
    let socket = home.0.join("run/engine.sock");
    let ctx = daemon::Ctx {
        net: Network {
            name: "anvil",
            chain_id: 31337,
            rpc_url: url.clone(),
        },
        store_path: store_path.clone(),
        db_path: home.0.join("state/history.db"),
        busy: Default::default(),
    };
    {
        let socket = socket.clone();
        std::thread::spawn(move || daemon::run(&socket, ctx).unwrap());
    }
    let mut c = Client::connect(&socket);

    // 1. Added: a confirmation, the policy password, then the device shows the address.
    let p = c.submit(json!({"intent": "wallet", "action": "add_ledger", "name": "hw"}));
    let Prompt::Confirm { lines } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(lines[0].text.contains("Ledger"));
    let p = c.answer(&p, Answer::Yes);
    assert!(matches!(prompt(&p), Prompt::Password { .. }), "{p:?}");
    let (ok, code, data, msg) = done(c.answer(
        &p,
        Answer::Secret {
            secret: POLICY_PASSWORD.into(),
        },
    ));
    assert!(ok, "{code} {msg}");
    assert_eq!(
        data["address"].as_str().unwrap().to_lowercase(),
        LEDGER_ADDRESS.to_lowercase()
    );
    let saved = store::load(&store_path).unwrap();
    assert_eq!(saved.payers[0].account, "", "no keystore");
    assert!(saved.payers[0].ledger.is_some());

    // 2. A payment: the card asks for no password, the device signs, it is mined.
    let kabir = eth(&url, KABIR);
    let p =
        c.submit(json!({"intent": "pay", "payer": "hw", "payees": [KABIR], "amounts": ["0.01"]}));
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert_eq!(card.signer.as_deref(), Some("ledger"));
    assert!(card.notes.join(" ").contains("Ledger"));
    assert!(!card.simulation.is_empty());
    let (ok, code, data, msg) = done(c.answer(
        &p,
        Answer::Secret {
            secret: String::new(),
        },
    ));
    assert!(ok, "{code} {msg} {data}");
    assert_eq!(
        eth(&url, KABIR) - kabir,
        U256::from(10_000_000_000_000_000u64)
    );

    // 3. Locked, the Ledger wallet pays nothing and the device is never asked.
    let p = c.submit(json!({"intent": "wallet", "action": "lock", "name": "hw"}));
    let (ok, ..) = done(c.answer(&p, Answer::Yes));
    assert!(ok);
    let (ok, code, _, _) = done(
        c.submit(json!({"intent": "pay", "payer": "hw", "payees": [KABIR], "amounts": ["0.01"]})),
    );
    assert!(!ok && code == "wallet_locked", "{code}");
}
