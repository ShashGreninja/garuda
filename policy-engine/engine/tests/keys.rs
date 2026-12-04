//! tier: integration
//! blocks: PE-DAEMON, PE-POLICY, PE-SEND
//!
//! Key management end to end on `anvil` (D224, D225), driven over the daemon's socket like the
//! wallet: a Foundry keystore (scrypt n = 2^13) is re-encrypted at n = 2^18 the first time its
//! password opens it on a card; a locked wallet pays nothing, its decision recorded; moving
//! out of a locked, EIP-7702-delegated wallet sends its USDT and ETH to the user's other wallet
//! picked on a prompt and removes the delegation; unlocking takes the policy password.
//!
//! Its own binary, so it owns `HOME` and the anvil it starts.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::time::{Duration, Instant};

use alloy_primitives::{Address, U256};
use engine_proto::{Answer, FromEngine, Prompt, ToEngine};
use policy_engine::cast::{TEST_USDT_RUNTIME, USDT_ANVIL};
use policy_engine::types::Network;
use policy_engine::{daemon, store};
use serde_json::{Value, json};

const KEYSTORE_PASSWORD: &str = "keystore-pass-1";
const POLICY_PASSWORD: &str = "policy-pass-1";
/// anvil's dev account 1: an address that only receives.
const KABIR: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
/// The user's other wallet, the one moved to (dev account 2; no key is used).
const SAFE: &str = "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC";
/// anvil's dev account 0, unlocked on anvil: mints the test USDT.
const MINTER: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";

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
            eprintln!("anvil not found: the key management test was not run");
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

fn usdt(url: &str, who: &str) -> U256 {
    let out = cast(&[
        "call",
        &USDT_ANVIL.to_string(),
        "balanceOf(address)(uint256)",
        who,
        "--rpc-url",
        url,
    ]);
    U256::from_str(out.split_whitespace().next().unwrap()).unwrap()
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

fn wallet(action: &str) -> Value {
    json!({"intent": "wallet", "action": action, "name": "savings"})
}

fn scrypt_n(file: &Path) -> u64 {
    let v: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    v["crypto"]["kdfparams"]["n"].as_u64().unwrap()
}

// regression: D224 D225
#[test]
fn keys_are_strengthened_locked_and_moved_out() {
    let home = TempDir(std::env::temp_dir().join(format!("pe-keys-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&home.0);
    std::fs::create_dir_all(&home.0).unwrap();
    // SAFETY: the only test in this binary; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("HOME", &home.0) };
    let Some((_anvil, url)) = start_anvil() else {
        return;
    };
    let usdt_addr = USDT_ANVIL.to_string();
    cast(&[
        "rpc",
        "anvil_setCode",
        &usdt_addr,
        TEST_USDT_RUNTIME.trim(),
        "--rpc-url",
        &url,
    ]);

    // A Foundry keystore (scrypt n = 2^13) in the engine's keystore folder, private.
    let keystores = home.0.join(".foundry/keystores");
    std::fs::create_dir_all(&keystores).unwrap();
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
    let from = std::fs::read_dir(&mine)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let keystore = keystores.join("savings");
    std::fs::copy(&from, &keystore).unwrap();
    std::fs::set_permissions(&keystore, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(scrypt_n(&keystore), 1 << 13);
    let payer_s = payer.to_string();
    cast(&[
        "rpc",
        "anvil_setBalance",
        &payer_s,
        "0xde0b6b3a7640000",
        "--rpc-url",
        &url,
    ]);
    cast(&[
        "send",
        &usdt_addr,
        "mint(address,uint256)",
        &payer_s,
        "100000000",
        "--from",
        MINTER,
        "--unlocked",
        "--rpc-url",
        &url,
    ]);

    let store_path = home.0.join("state/store.json");
    {
        let mut s = store::Store::open(&store_path).unwrap();
        s.data.password_hash =
            Some(policy_engine::password::hash(&store_path, POLICY_PASSWORD).unwrap());
        for (name, address, account) in [
            ("savings", payer, "savings"),
            ("safe", Address::from_str(SAFE).unwrap(), "safe"),
        ] {
            s.data.payers.push(store::Payer {
                name: name.into(),
                address,
                account: account.into(),
                locked: false,
                ledger: None,
            });
        }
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
    let pay = json!({"intent": "pay", "payer": "savings", "payees": [KABIR], "amounts": ["0.01"]});

    // 1. The first card's password re-encrypts the keystore at n = 2^18; the address is the same.
    let p = c.submit(pay.clone());
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(!card.simulation.is_empty(), "simulated before the card");
    let (ok, code, data, msg) = done(c.answer(
        &p,
        Answer::Secret {
            secret: KEYSTORE_PASSWORD.into(),
        },
    ));
    assert!(ok, "{code} {msg} {data}");
    assert_eq!(scrypt_n(&keystore), 1 << 18, "strengthened");
    assert_eq!(
        std::fs::metadata(&keystore).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // 2. Locked: no password asked, nothing paid.
    let p = c.submit(wallet("lock"));
    let Prompt::Confirm { lines } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(!lines[0].needs_password);
    let (ok, ..) = done(c.answer(&p, Answer::Yes));
    assert!(ok);
    let kabir = eth(&url, KABIR);
    let (ok, code, _, msg) = done(c.submit(pay.clone()));
    assert!(!ok && code == "wallet_locked", "{code} {msg}");
    assert_eq!(eth(&url, KABIR), kabir);

    // 3. Delegated (EIP-7702), then moved out to "safe", picked on the engine's prompt.
    let delegation = "0xef0100000000000000000000000000000000000000c0de";
    cast(&[
        "rpc",
        "anvil_setCode",
        &payer_s,
        delegation,
        "--rpc-url",
        &url,
    ]);
    let (safe_eth, safe_usdt) = (eth(&url, SAFE), usdt(&url, SAFE));
    let held = usdt(&url, &payer_s);
    let p = c.submit(wallet("move_out"));
    let Prompt::Mode { options, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert_eq!(
        options.iter().map(|o| o.code.as_str()).collect::<Vec<_>>(),
        ["safe"],
        "only the user's other unlocked wallets"
    );
    let p = c.answer(
        &p,
        Answer::Choice {
            choice: "safe".into(),
            remember: false,
        },
    );
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    let notes = card.notes.join("\n");
    assert!(notes.contains("EIP-7702 delegation"), "{notes}");
    assert!(notes.contains("100 USDT"), "{notes}");
    assert!(!card.simulation.is_empty());
    let (ok, code, data, msg) = done(c.answer(
        &p,
        Answer::Secret {
            secret: KEYSTORE_PASSWORD.into(),
        },
    ));
    assert!(ok, "{code} {msg} {data}");
    assert_eq!(data["delegation_removed"], true);
    assert_eq!(usdt(&url, &payer_s), U256::ZERO);
    assert_eq!(usdt(&url, SAFE) - safe_usdt, held);
    assert!(
        eth(&url, &payer_s) < U256::from(1_000_000_000_000_000u64),
        "only gas dust stays"
    );
    assert!(eth(&url, SAFE) > safe_eth);
    assert_eq!(
        cast(&["code", &payer_s, "--rpc-url", &url]),
        "0x",
        "delegation removed"
    );

    // 4. Unlocking takes the policy password.
    let p = c.submit(wallet("unlock"));
    let Prompt::Confirm { lines } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(lines[0].needs_password);
    let p = c.answer(&p, Answer::Yes);
    assert!(matches!(prompt(&p), Prompt::Password { .. }), "{p:?}");
    let (ok, code, _, msg) = done(c.answer(
        &p,
        Answer::Secret {
            secret: POLICY_PASSWORD.into(),
        },
    ));
    assert!(ok, "{code} {msg}");
    assert!(
        !store::load(&store_path).unwrap().payers[0].locked,
        "unlocked"
    );
}
