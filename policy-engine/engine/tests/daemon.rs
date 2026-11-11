//! f03_engine_refactor. The daemon end to end on `anvil`, driven over its socket the way the
//! wallet drives it: set the policy password, add a wallet from a keystore, allow reads,
//! propose a payee, pay (the keystore password approves), go over a cap, decline.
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
use engine_proto::{Admin, Answer, FromEngine, Prompt, Query, ToEngine};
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

    fn submit(&mut self, request: Value) -> FromEngine {
        let id = self.id();
        self.send(&ToEngine::Submit { id, request });
        self.recv()
    }

    fn admin(&mut self, op: Admin) -> FromEngine {
        let id = self.id();
        self.send(&ToEngine::Admin { id, op });
        self.recv()
    }

    fn query(&mut self, query: Query) -> FromEngine {
        let id = self.id();
        self.send(&ToEngine::Query { id, query });
        self.recv()
    }

    /// Answers the prompt `p` and returns what comes next.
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

fn pay(amount: &str) -> Value {
    json!({"intent": "pay", "payer": "savings", "payees": ["vinay"], "amounts": [amount]})
}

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

    // The policy password, chosen once.
    let p = c.admin(Admin::PasswordSet);
    assert_eq!(prompt(&p), &Prompt::NewPassword);
    assert!(done(c.answer(&p, secret(POLICY_PASSWORD))).0);

    // A wallet from a keystore: its password proves the address; a wrong one is re-asked.
    let p = c.admin(Admin::PayerAdd {
        name: "savings".into(),
        keystore,
    });
    let p = c.answer(&p, secret("wrong"));
    assert!(matches!(
        prompt(&p),
        Prompt::KeystorePassword { wrong_tries: 1, .. }
    ));
    let (ok, _, data) = done(c.answer(&p, secret(KEYSTORE_PASSWORD)));
    assert!(ok);
    assert_eq!(data["address"], json!(payer));
    assert!(home.0.join(".foundry/keystores/savings").exists());

    // Reads are refused until allowed, and allowing needs the policy password.
    assert_eq!(done(c.query(Query::Caps)).1, "refused");
    let p = c.admin(Admin::PipelineAllow);
    assert!(done(c.answer(&p, secret(POLICY_PASSWORD))).0);
    let (_, _, dir) = done(c.query(Query::Directory));
    assert_eq!(dir["payers"][0]["name"], "savings");

    // A payee proposal changes nothing until approved, then needs the policy password.
    let add = json!({"intent": "config", "changes": [
        {"change": "payee_add", "name": "vinay", "address": VINAY, "weekly_cap": "0.1"}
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
    let p = c.submit(pay("0.01"));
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

    // A second client is answered while the first waits at the card.
    let mut other = Client::connect(&socket);
    assert!(done(other.query(Query::Caps)).0);

    let p = c.answer(&p, secret("wrong"));
    assert!(matches!(prompt(&p), Prompt::Approve { wrong_tries: 1, .. }));
    let (ok, code, data) = done(c.answer(&p, secret(KEYSTORE_PASSWORD)));
    assert!(ok, "{code} {data}");
    assert_eq!(data["txs"][0]["status"], "sent");
    assert_eq!(
        balance(&url, VINAY) - before,
        U256::from(10_000_000_000_000_000u64)
    );

    // Over the weekly cap: the policy password is asked; cancelling sends nothing.
    let p = c.submit(pay("0.2"));
    assert!(
        matches!(prompt(&p), Prompt::Password { details, .. } if details[0].contains("weekly"))
    );
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");

    // Declining the card sends nothing.
    let p = c.submit(pay("0.01"));
    assert_eq!(done(c.answer(&p, Answer::Cancel)).1, "declined");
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

    // What the daemon doesn't do (yet), and names it doesn't know.
    let recurring = json!({"intent": "recurring", "payer": "savings", "payees": ["vinay"],
        "amounts": ["0.01"], "starts": ["2030-01-01"], "every": ["month"], "counts": [2], "caps": ["0.01"]});
    assert_eq!(done(c.submit(recurring)).1, "unsupported");
    let (_, code, _) = done(c.submit(
        json!({"intent": "pay", "payer": "savings", "payees": ["nobody"], "amounts": ["0.01"]}),
    ));
    assert_eq!(code, "unknown_payee");
}
