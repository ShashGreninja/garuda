//! policy-engine-daemon-intents-remaining (D101). Tokens, `rate` and `swap` against the real
//! Uniswap v3 contracts, on an anvil fork of Sepolia. Runs only when `SEPOLIA_RPC_URL` is set
//! (any Sepolia RPC; nothing is sent to it, the fork is local); otherwise it passes at once.
//!
//! On the fork: a rate, a swap of ETH for USDC, USDC to two payees in one BatchPayer batch
//! (deploy, exact approve, `payTokenChunk`), the same switched to one transaction each, an
//! exact-buy swap of USDC for ETH whose approval is reset after, and a recurring USDC
//! payment refused.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::time::{Duration, Instant};

use alloy_primitives::{Address, U256};
use engine_proto::{Admin, Answer, FromEngine, Prompt, ToEngine};
use policy_engine::daemon;
use policy_engine::types::Network;
use serde_json::{Value, json};

const KEYSTORE_PASSWORD: &str = "keystore-pass-1";
const POLICY_PASSWORD: &str = "policy-pass-1";
const USDC: &str = "0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238";
const ROUTER: &str = "0x3bFA4769FB09eefC5a80d6E87c3B9C650f7Ae48E";

struct Kill(Child);

impl Drop for Kill {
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

fn number(s: &str) -> U256 {
    U256::from_str(s.split_whitespace().next().unwrap()).unwrap()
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
        format!("c{}", self.n)
    }

    fn send(&mut self, m: &ToEngine) {
        self.w.write_all(&engine_proto::line(m)).unwrap();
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
        self.send(&ToEngine::Submit {
            id,
            request,
            attachments: vec![],
        });
        self.recv()
    }

    fn admin(&mut self, op: Admin) -> FromEngine {
        let id = self.id();
        self.send(&ToEngine::Admin { id, op });
        self.recv()
    }

    fn answer(&mut self, p: &FromEngine, answer: Answer) -> FromEngine {
        let FromEngine::Prompt { id: re, .. } = p else {
            panic!("expected a prompt, got {p:?}");
        };
        let id = self.id();
        self.send(&ToEngine::Answer {
            id,
            re: re.clone(),
            answer,
        });
        self.recv()
    }
}

fn secret(s: &str) -> Answer {
    Answer::Secret { secret: s.into() }
}

fn done(m: FromEngine) -> (bool, String, Value) {
    match m {
        FromEngine::Done {
            ok,
            code,
            data,
            message,
            ..
        } => (ok, format!("{code}: {message}"), data),
        other => panic!("expected done, got {other:?}"),
    }
}

fn notes(p: &FromEngine) -> Vec<String> {
    match p {
        FromEngine::Prompt {
            prompt: Prompt::Approve { card, .. },
            ..
        } => card.notes.clone(),
        other => panic!("expected a card, got {other:?}"),
    }
}

/// Approves every card that comes (a setup card, then the payments'), with `answer`.
fn approve_all(
    c: &mut Client,
    mut p: FromEngine,
    answer: impl Fn() -> Answer,
) -> (bool, String, Value) {
    loop {
        match &p {
            FromEngine::Prompt {
                prompt: Prompt::Approve { .. },
                ..
            } => p = c.answer(&p, answer()),
            _ => return done(p),
        }
    }
}

#[test]
fn tokens_rates_and_swaps_on_a_sepolia_fork() {
    let Ok(fork) = std::env::var("SEPOLIA_RPC_URL") else {
        eprintln!("SEPOLIA_RPC_URL is not set: the Sepolia fork test is skipped");
        return;
    };
    let home = TempDir(std::env::temp_dir().join(format!("pe-fork-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&home.0);
    std::fs::create_dir_all(&home.0).unwrap();
    // SAFETY: the only test in this binary.
    unsafe { std::env::set_var("HOME", &home.0) };
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let _anvil = Kill(
        Command::new("anvil")
            .args(["--fork-url", &fork, "--port", &port.to_string(), "--silent"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("starting anvil"),
    );
    let url = format!("http://127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !Command::new("cast")
        .args(["chain-id", "--rpc-url", &url])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        assert!(Instant::now() < deadline, "the fork did not start");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(cast(&["chain-id", "--rpc-url", &url]), "11155111");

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
        .unwrap();
    cast(&[
        "rpc",
        "anvil_setBalance",
        &payer.to_string(),
        "0x8ac7230489e80000",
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
    {
        let mut store =
            policy_engine::store::Store::open(&home.0.join("state/store.json")).unwrap();
        store.data.password_hash = Some(policy_engine::password::hash(POLICY_PASSWORD).unwrap());
        store.save().unwrap();
    }
    let socket = home.0.join("run/engine.sock");
    let ctx = daemon::Ctx {
        net: Network {
            name: "sepolia",
            chain_id: 11_155_111,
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
    let p = c.admin(Admin::PayerAdd {
        name: "savings".into(),
        keystore,
    });
    let p = c.answer(&p, secret(POLICY_PASSWORD));
    assert!(done(c.answer(&p, secret(KEYSTORE_PASSWORD))).0);
    let p = c.admin(Admin::PipelineAllow);
    assert!(done(c.answer(&p, secret(POLICY_PASSWORD))).0);
    let usdc = |who: &str| {
        number(&cast(&[
            "call",
            USDC,
            "balanceOf(address)(uint256)",
            who,
            "--rpc-url",
            &url,
        ]))
    };
    let me = payer.to_string();
    let key = || secret(KEYSTORE_PASSWORD);

    // A rate from QuoterV2.
    let (ok, why, rate) = done(c.submit(json!({"intent": "rate", "base": "ETH", "quote": "USDC"})));
    assert!(ok, "{why}");
    assert!(
        rate["source"].as_str().unwrap().contains("QuoterV2"),
        "{rate}"
    );
    assert_ne!(rate["amount_out"], "0", "{rate}");

    // Swap 1 ETH for USDC: one card, then USDC in the wallet, at least the minimum.
    let p = c.submit(
        json!({"intent": "swap", "payer": "savings", "sell": "ETH", "buy": "USDC",
        "exact": "sell", "amount": "1"}),
    );
    assert!(
        notes(&p)[0].starts_with("Swap 1 ETH for at least"),
        "{:?}",
        notes(&p)
    );
    let (ok, why, data) = approve_all(&mut c, p, key);
    assert!(ok, "{why} {data}");
    let got = usdc(&me);
    let min = policy_engine::tokens::units(data["amount_out_min"].as_str().unwrap(), 6).unwrap();
    assert!(got >= min && !got.is_zero(), "{got} < {min}");

    // USDC to two payees, one batch through the BatchPayer: deploy card, then the payments.
    let (a, b) = (
        "0x1000000000000000000000000000000000000001",
        "0x1000000000000000000000000000000000000002",
    );
    let pay = |amounts: [&str; 2]| {
        json!({"intent": "pay", "payer": "savings", "payees": [a, b],
        "amounts": amounts, "assets": ["USDC", "USDC"]})
    };
    // Real Sepolia addresses may hold USDC already: only the change is checked.
    let start_bal = (usdc(a), usdc(b));
    let p = c.submit(pay(["1.5", "2"]));
    let (ok, why, data) = approve_all(&mut c, p, key);
    assert!(ok, "{why} {data}");
    assert_eq!(
        data["txs"][0]["tx_hash"], data["txs"][1]["tx_hash"],
        "{data}"
    );
    assert_eq!(data["txs"][0]["asset"], "USDC");
    assert_eq!(
        (usdc(a) - start_bal.0, usdc(b) - start_bal.1),
        (U256::from(1_500_000u64), U256::from(2_000_000u64))
    );
    // The same switched on the card to one transaction each.
    let p = c.submit(pay(["0.5", "0.5"]));
    let (ok, why, data) = approve_all(&mut c, p, || Answer::Approve {
        secret: KEYSTORE_PASSWORD.into(),
        tags: vec![],
        ticked: None,
        separate: true,
    });
    assert!(ok, "{why} {data}");
    assert_ne!(
        data["txs"][0]["tx_hash"], data["txs"][1]["tx_hash"],
        "{data}"
    );
    assert_eq!(
        (usdc(a) - start_bal.0, usdc(b) - start_bal.1),
        (U256::from(2_000_000u64), U256::from(2_500_000u64))
    );

    // Buy exactly 0.001 ETH with USDC: approve, swap, reset; no allowance left.
    let before = number(&cast(&["balance", &me, "--rpc-url", &url]));
    let p = c.submit(
        json!({"intent": "swap", "payer": "savings", "sell": "USDC", "buy": "ETH",
        "exact": "buy", "amount": "0.001"}),
    );
    let (ok, why, data) = approve_all(&mut c, p, key);
    assert!(ok, "{why} {data}");
    let allowance = number(&cast(&[
        "call",
        USDC,
        "allowance(address,address)(uint256)",
        &me,
        ROUTER,
        "--rpc-url",
        &url,
    ]));
    assert!(allowance.is_zero(), "{allowance}");
    let after = number(&cast(&["balance", &me, "--rpc-url", &url]));
    // Gas costs less than the 0.001 ETH bought on a fork's low base fee.
    assert!(
        after + U256::from(1_000_000_000_000_000u64) > before,
        "{before} -> {after}"
    );

    // Recurring payments stay ETH only (INADEQUACIES #57).
    let start = policy_engine::batch::mandate::fmt_day(policy_engine::batch::mandate::today());
    let (ok, why, _) = done(c.submit(json!({"intent": "recurring", "payer": "savings",
        "payees": [a], "amounts": ["1"], "starts": [start], "every": ["week"], "counts": [1],
        "caps": ["1"], "assets": ["USDC"]})));
    assert!(!ok && why.starts_with("unsupported"), "{why}");
}
