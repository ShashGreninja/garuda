//! Shared harness: a temp HOME, a local anvil, the real daemon on a Unix socket in that HOME,
//! and a client that speaks `docs/ENGINE-SOCKET.md` like the wallet does. Testnet only:
//! anvil on 127.0.0.1, keys made by `cast wallet new` inside the temp HOME.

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

pub const KEYSTORE_PASSWORD: &str = "keystore-pass-1";
pub const POLICY_PASSWORD: &str = "policy-pass-1";

pub struct TempHome(pub PathBuf);

impl TempHome {
    pub fn new(tag: &str) -> TempHome {
        let p = std::env::temp_dir().join(format!("pe-redteam-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempHome(p)
    }
    pub fn store(&self) -> PathBuf {
        self.0.join("state/store.json")
    }
    pub fn db(&self) -> PathBuf {
        self.0.join("state/history.db")
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub struct Anvil(Child, pub String);

impl Drop for Anvil {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn cast(args: &[&str]) -> String {
    let out = Command::new("cast").args(args).output().expect("running cast (install Foundry)");
    assert!(out.status.success(), "cast {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub fn start_anvil() -> Anvil {
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let child = Command::new("anvil")
        .args(["--port", &port.to_string(), "--silent"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("starting anvil (install Foundry)");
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
    Anvil(child, url)
}

pub fn balance(url: &str, who: &str) -> U256 {
    U256::from_str(&cast(&["balance", who, "--rpc-url", url])).unwrap()
}

/// Starts the real daemon in this process. `rpc_url` may point nowhere for tests that never
/// reach the chain.
pub fn start_daemon(home: &TempHome, rpc_url: &str) -> PathBuf {
    let socket = home.0.join("run/engine.sock");
    let ctx = daemon::Ctx {
        net: Network {
            name: "anvil",
            chain_id: 31337,
            rpc_url: rpc_url.to_string(),
        },
        store_path: home.store(),
        db_path: home.db(),
        busy: Default::default(),
    };
    let s = socket.clone();
    std::thread::spawn(move || daemon::run(&s, ctx).unwrap());
    socket
}

/// What `policy-engine password set` does as the engine user (never over the socket, D90).
pub fn set_policy_password(home: &TempHome) {
    let mut store = policy_engine::store::Store::open(&home.store()).unwrap();
    store.data.password_hash = Some(policy_engine::password::hash(POLICY_PASSWORD).unwrap());
    store.save().unwrap();
}

pub fn allow_reads_directly(home: &TempHome) {
    let mut store = policy_engine::store::Store::open(&home.store()).unwrap();
    store.data.pipeline_reads = true;
    store.save().unwrap();
}

/// A fresh Foundry keystore in `<home>/mine`, funded with 100 ETH on anvil.
pub fn funded_keystore(home: &TempHome, url: &str) -> (Address, Value) {
    let mine = home.0.join("mine");
    std::fs::create_dir_all(&mine).unwrap();
    let printed = cast(&["wallet", "new", mine.to_str().unwrap(), "--unsafe-password", KEYSTORE_PASSWORD]);
    let payer = printed
        .split_whitespace()
        .find_map(|w| Address::from_str(w).ok())
        .expect("cast printed the address");
    cast(&["rpc", "anvil_setBalance", &payer.to_string(), "0x56bc75e2d63100000", "--rpc-url", url]);
    let file = std::fs::read_dir(&mine).unwrap().next().unwrap().unwrap().path();
    (payer, serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap())
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

pub struct Client {
    pub r: BufReader<UnixStream>,
    pub w: UnixStream,
    n: u32,
}

impl Client {
    pub fn connect(path: &Path) -> Client {
        let deadline = Instant::now() + Duration::from_secs(10);
        let s = loop {
            match UnixStream::connect(path) {
                Ok(s) => break s,
                Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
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

    pub fn id(&mut self) -> String {
        self.n += 1;
        format!("c{}", self.n)
    }

    pub fn send(&mut self, m: &ToEngine) {
        self.w.write_all(&engine_proto::line(m)).unwrap();
    }

    pub fn send_raw(&mut self, line: &[u8]) {
        self.w.write_all(line).unwrap();
    }

    pub fn recv(&mut self) -> FromEngine {
        let mut line = String::new();
        self.r.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"))
    }

    /// Submits `request` with `requested_at` = now unless it already has one.
    pub fn submit(&mut self, mut request: Value) -> FromEngine {
        if let Some(o) = request.as_object_mut() {
            o.entry("requested_at").or_insert(json!(now()));
        }
        let id = self.id();
        self.send(&ToEngine::Submit {
            id,
            request,
            attachments: vec![],
        });
        self.recv()
    }

    pub fn admin(&mut self, op: Admin) -> FromEngine {
        let id = self.id();
        self.send(&ToEngine::Admin { id, op });
        self.recv()
    }

    pub fn query(&mut self, query: Query) -> FromEngine {
        let id = self.id();
        self.send(&ToEngine::Query { id, query });
        self.recv()
    }

    pub fn answer(&mut self, p: &FromEngine, answer: Answer) -> FromEngine {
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

    pub fn hello(&mut self) -> FromEngine {
        let id = self.id();
        self.send(&ToEngine::Hello {
            id,
            version: engine_proto::VERSION,
        });
        self.recv()
    }
}

pub fn secret(s: &str) -> Answer {
    Answer::Secret { secret: s.into() }
}

pub fn prompt(m: &FromEngine) -> &Prompt {
    match m {
        FromEngine::Prompt { prompt, .. } => prompt,
        other => panic!("expected a prompt, got {other:?}"),
    }
}

/// `(ok, code, data)` of a `done`.
pub fn done(m: FromEngine) -> (bool, String, Value) {
    match m {
        FromEngine::Done { ok, code, data, .. } => (ok, code, data),
        other => panic!("expected done, got {other:?}"),
    }
}

pub fn code(m: FromEngine) -> String {
    done(m).1
}

/// Adds the keystore as wallet `savings` over the socket (policy password, then keystore).
pub fn add_payer(c: &mut Client, keystore: Value) {
    let p = c.admin(Admin::PayerAdd {
        name: "savings".into(),
        keystore,
    });
    let p = c.answer(&p, secret(POLICY_PASSWORD));
    let (ok, code, data) = done(c.answer(&p, secret(KEYSTORE_PASSWORD)));
    assert!(ok, "payer_add: {code} {data}");
}

/// A `config` request answered yes, with the policy password when asked.
pub fn config(c: &mut Client, changes: Value) {
    let mut m = c.submit(json!({"intent": "config", "changes": changes}));
    loop {
        m = match prompt(&m) {
            Prompt::Confirm { .. } => c.answer(&m, Answer::Yes),
            Prompt::Password { .. } => c.answer(&m, secret(POLICY_PASSWORD)),
            other => panic!("config: unexpected prompt {other:?}"),
        };
        if !matches!(m, FromEngine::Prompt { .. }) {
            break;
        }
    }
    let (ok, code, data) = done(m);
    assert!(ok, "config: {code} {data}");
}

/// The daemon's settling pass (and the executor's runs), on demand: `clear_pending`, "no" to
/// every stuck payment.
pub fn reconcile(c: &mut Client) {
    let mut m = c.admin(Admin::ClearPending);
    while let FromEngine::Prompt { .. } = m {
        m = c.answer(&m, Answer::No);
    }
    assert!(done(m).0);
}

pub fn db_bytes(home: &TempHome) -> u64 {
    ["history.db", "history.db-wal"]
        .iter()
        .filter_map(|f| std::fs::metadata(home.0.join("state").join(f)).ok())
        .map(|m| m.len())
        .sum()
}
