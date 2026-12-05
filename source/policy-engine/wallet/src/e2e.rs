//! tier: e2e
//! blocks: FE-AGENT, FE-WALLET, FE-SANDBOX, PL-SERVE, PL-CORE, PL-ORCH, PL-GATE, PE-DAEMON, PE-POLICY, PE-SIGN, PE-SEND
//! Both user paths end to end (reference/TESTING.md), through the wallet's event loop, the
//! sandboxed `python -I -m pipeline.serve` child, the `policy-engine` daemon binary, `cast` and
//! anvil. The test uses the wallet's own keyboard and mouse handlers and draws cards into
//! an in-memory terminal.
//! - The external agent: its `submit_script` through the real MCP server process and the
//!   wallet's agent socket. No model runs on this path (pipeline D75).
//! - Typed text: the Planner is the wallet's `custom` provider, pointed at a fake
//!   OpenAI-compatible server in this test that answers with scripted plans. The pipeline's
//!   real model client, masking and schema check run; nothing in the pipeline is test-only.
//!
//! Needs anvil and cast (as `engine/tests/daemon.rs`), the repo's `.venv` (`uv sync`) and
//! Landlock, and port 8545 free (the engine's pinned anvil URL); without the last three it is skipped, unless `TEST_REQUIRE_TOOLS=1` (CI).

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;

const KEYSTORE_PASSWORD: &str = "e2e-keystore-pass-1";
const POLICY_PASSWORD: &str = "e2e-policy-pass-1";
// Anvil's dev accounts 1 and 5: test-only addresses.
const ALICE: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
const STRANGER: &str = "0x9965507D1a55bcC2695C58ba16FB37d819B0A4dc";

struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn repo() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

fn run(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// The `policy-engine` and `wallet` binaries, built now; their paths as cargo reports them.
fn built(name: &str) -> PathBuf {
    let out = run(Command::new(env!("CARGO"))
        .args([
            "build",
            "-q",
            "-p",
            "policy-engine",
            "-p",
            "wallet",
            "--bins",
        ])
        .args(["--message-format", "json"])
        .args([
            "--manifest-path",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../Cargo.toml"),
        ]));
    out.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == name)
        .and_then(|m| m["executable"].as_str().map(PathBuf::from))
        .unwrap_or_else(|| panic!("cargo built no {name} binary"))
}

fn cast(args: &[&str]) -> String {
    run(Command::new("cast").args(args)).trim().to_string()
}

fn wei(url: &str, who: &str) -> u128 {
    cast(&["balance", who, "--rpc-url", url]).parse().unwrap()
}

/// anvil, a funded keystore, the daemon binary with a policy password, the wallet `savings`,
/// reads allowed and the payee alice (0.05 per payment, 0.1 a week).
struct Chain {
    url: String,
    payer: String,
    socket: PathBuf,
    home: PathBuf,
    _anvil: Kill,
    _daemon: Kill,
}

impl Drop for Chain {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn start_chain(home: &Path) -> Chain {
    // The engine pins anvil to 127.0.0.1:8545 (cast.rs), as scripts/demo.sh runs it.
    let port = 8545;
    let anvil = Kill(
        Command::new("anvil")
            .args(["--port", &port.to_string(), "--silent"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("starting anvil. Is Foundry installed and on PATH?"),
    );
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

    // The user's keystore, outside the engine's folder; 1 ETH on it.
    let mine = home.join("mine");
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
        .find(|w| w.starts_with("0x") && w.len() == 42)
        .expect("cast printed the address")
        .to_string();
    cast(&[
        "rpc",
        "anvil_setBalance",
        &payer,
        "0xde0b6b3a7640000",
        "--rpc-url",
        &url,
    ]);
    let file = std::fs::read_dir(&mine).unwrap().next().unwrap().unwrap();
    let keystore: Value = serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap();

    // The policy password is set outside the socket (BUG-12), as `policy-engine password set`.
    let engine_home = home.join("engine");
    let store_path = engine_home.join("store.json");
    std::fs::create_dir_all(&engine_home).unwrap();
    {
        // Its lock is held until it is dropped, so before the daemon starts.
        let mut store = policy_engine::store::Store::open(&store_path).unwrap();
        store.data.password_hash =
            Some(policy_engine::password::hash(&store_path, POLICY_PASSWORD).unwrap());
        store.save().unwrap();
    }

    let socket = home.join("engine.sock");
    let engine = built("policy-engine");
    let daemon = Kill(
        Command::new(&engine)
            .arg("--store")
            .arg(&store_path)
            .arg("--db")
            .arg(engine_home.join("history.db"))
            .args(["daemon", "--network", "anvil", "--socket"])
            .arg(&socket)
            .env("HOME", &engine_home)
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(home.join("daemon.log")).unwrap())
            .spawn()
            .unwrap_or_else(|e| panic!("starting {}: {e}", engine.display())),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while UnixStream::connect(&socket).is_err() {
        assert!(Instant::now() < deadline, "the daemon did not start");
        std::thread::sleep(Duration::from_millis(100));
    }

    // Seeded over the socket the way scripts/seed.py does, answering each prompt.
    let mut seed = Seeder::connect(&socket, keystore);
    seed.submit(json!({"intent": "wallet", "action": "add", "name": "savings"}));
    seed.submit(json!({"intent": "directory", "changes": [
        // Each cap kind is set in ETH, USDC and USDT together (D187, D188).
        {"change": "payee_add", "name": "alice", "address": ALICE, "tx_cap": "0.05", "weekly_cap": "0.1",
         "usdc_tx_cap": "50", "usdc_weekly_cap": "100", "usdt_tx_cap": "50", "usdt_weekly_cap": "100"},
    ]}));
    Chain {
        url,
        payer,
        socket,
        home: home.to_path_buf(),
        _anvil: anvil,
        _daemon: daemon,
    }
}

struct Seeder {
    w: UnixStream,
    r: BufReader<UnixStream>,
    n: u32,
    keystore: Value,
}

impl Seeder {
    fn connect(socket: &Path, keystore: Value) -> Seeder {
        let w = UnixStream::connect(socket).unwrap();
        let r = BufReader::new(w.try_clone().unwrap());
        let mut s = Seeder {
            w,
            r,
            n: 0,
            keystore,
        };
        let ready = s.call(json!({"type": "hello", "version": engine_proto::VERSION}));
        assert_eq!(ready["type"], "ready", "{ready}");
        s
    }

    fn send(&mut self, mut msg: Value) -> String {
        self.n += 1;
        let id = format!("seed{}", self.n);
        msg["id"] = json!(id);
        writeln!(self.w, "{msg}").unwrap();
        id
    }

    /// Sends `msg`, answers its prompts as the user would, returns the `done` (or `ready`).
    fn call(&mut self, msg: Value) -> Value {
        self.send(msg);
        loop {
            let mut line = String::new();
            self.r.read_line(&mut line).unwrap();
            let m: Value = serde_json::from_str(&line).unwrap();
            if m["type"] != "prompt" {
                return m;
            }
            let answer = match m["prompt"]["kind"].as_str().unwrap() {
                "confirm" => json!({"kind": "yes"}),
                "password" => json!({"kind": "secret", "secret": POLICY_PASSWORD}),
                "keystore_file" => json!({"kind": "keystore", "keystore": self.keystore}),
                "keystore_password" => json!({"kind": "secret", "secret": KEYSTORE_PASSWORD}),
                other => panic!("seeding: unexpected prompt {other}: {m}"),
            };
            self.send(json!({"type": "answer", "re": m["id"], "answer": answer}));
        }
    }

    fn submit(&mut self, mut request: Value) {
        request["requested_at"] = json!(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
        );
        let d = self.call(json!({"type": "submit", "request": request}));
        assert_eq!(d["ok"], true, "seeding {request}: {d}");
    }
}

/// One agent: a `python -I -m pipeline.mcp` process, its own key, so its own identity.
struct Mcp {
    child: Kill,
    w: ChildStdin,
    r: BufReader<ChildStdout>,
    n: u32,
}

impl Mcp {
    fn start(agent_socket: &Path) -> Mcp {
        let mut child = Command::new(repo().join(".venv/bin/python"))
            .args(["-I", "-m", "pipeline.mcp"])
            .current_dir("/")
            .env("PIPELINE_AGENT_SOCKET", agent_socket)
            .env("PIPELINE_MCP_WALLETS", "savings")
            .env("PIPELINE_AGENT_NAME", "e2e-agent")
            // Long enough that submit_script answers with the outcome, not a ticket.
            .env("PIPELINE_AGENT_WAIT", "120")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let w = child.stdin.take().unwrap();
        let r = BufReader::new(child.stdout.take().unwrap());
        let mut m = Mcp {
            child: Kill(child),
            w,
            r,
            n: 0,
        };
        let init = m.rpc(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {},
                   "clientInfo": {"name": "e2e-agent", "version": "1"}}),
        );
        assert!(init["result"].is_object(), "{init}");
        m
    }

    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.n += 1;
        let msg = json!({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params});
        writeln!(self.w, "{msg}").unwrap();
        let mut line = String::new();
        let _ = self.r.read_line(&mut line);
        // Empty when the process was killed (scenario 5).
        serde_json::from_str(&line).unwrap_or(Value::Null)
    }

    /// `submit_script` on its own thread (it waits for the user); the tool's JSON answer.
    fn submit(mut self, script: &str, user_text: &str) -> std::thread::JoinHandle<(Mcp, Value)> {
        let args = json!({"name": "submit_script",
                          "arguments": {"script": script, "user_text": user_text}});
        std::thread::spawn(move || {
            let out = self.rpc("tools/call", args);
            let text = out["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_default();
            let v = serde_json::from_str(text).unwrap_or_else(|_| json!({"raw": out}));
            (self, v)
        })
    }
}

/// The wallet as `wallet --agent` builds it in `main`, minus the terminal.
struct Wallet {
    app: App,
    rx: mpsc::Receiver<Ev>,
    agent_socket: PathBuf,
    _guard: agent::Guard,
}

/// One chain at a time: the engine pins anvil to port 8545.
static ONE_CHAIN: Mutex<()> = Mutex::new(());

/// A fake OpenAI-compatible model on 127.0.0.1: each chat completion gets the next queued
/// reply (a 500 when none is queued); every request body is kept.
struct FakeModel {
    url: String,
    replies: Arc<Mutex<VecDeque<String>>>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl FakeModel {
    fn start() -> FakeModel {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let replies = Arc::new(Mutex::new(VecDeque::<String>::new()));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (q, s) = (replies.clone(), seen.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut r = BufReader::new(stream.try_clone().unwrap());
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; len];
                if std::io::Read::read_exact(&mut r, &mut body).is_err() {
                    continue;
                }
                s.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&body).into_owned());
                let (status, out) = match q.lock().unwrap().pop_front() {
                    Some(content) => (
                        "200 OK",
                        json!({
                            "id": "e2e", "object": "chat.completion", "created": 0, "model": "scripted",
                            "choices": [{"index": 0, "finish_reason": "stop",
                                         "message": {"role": "assistant", "content": content}}],
                            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
                        }),
                    ),
                    None => (
                        "500 Internal Server Error",
                        json!({"error": {"message": "no scripted reply"}}),
                    ),
                };
                let out = out.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                    out.len()
                );
            }
        });
        FakeModel { url, replies, seen }
    }

    /// Queues the Planner's next answer: a program.
    fn plan(&self, script: &str) {
        let p = json!({"kind": "program", "reply": "doing it", "script": script, "schemas": null});
        self.replies.lock().unwrap().push_back(p.to_string());
    }

    fn calls(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

fn start_wallet(chain: &Chain, planner: Option<&FakeModel>) -> Wallet {
    let stream = UnixStream::connect(&chain.socket).unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = stream.try_clone().unwrap();
    let engine_tx = tx.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            let Ok(line) = line else { break };
            if let Ok(m) = serde_json::from_str::<FromEngine>(&line) {
                let _ = engine_tx.send(Ev::Engine(Box::new(m)));
            }
        }
        let _ = engine_tx.send(Ev::Closed);
    });
    let agent_tx = tx.clone();
    let mut app = App::new(stream, tx, Some("savings".into()));
    let agent_socket = chain.home.join("agent/agent.sock");
    let guard = agent::listen(&agent_socket, move |plan| {
        let _ = agent_tx.send(Ev::Agent(Box::new(plan)));
    })
    .unwrap();
    app.agent_path = Some(agent_socket.clone());
    // Models picked: the fake one, or the local default, which nothing calls on the agent path.
    app.models.dir = Some(chain.home.join("config"));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(chain.home.join("config"))
        .unwrap();
    app.models.saved = true;
    if let Some(fake) = planner {
        app.models.models.planner = models::Role {
            provider: "custom".into(),
            model: "scripted".into(),
            url: fake.url.clone(),
        };
        app.models.models.runnable(0, None).unwrap();
        app.config =
            app.models
                .models
                .to_config(app.models.dir.as_deref(), "medium", &json!("savings"));
    }
    app.hello();
    let mut w = Wallet {
        app,
        rx,
        agent_socket,
        _guard: guard,
    };
    w.pump_until("the engine's ready", |a| a.last_ready.is_some());
    // The real launcher's command (sandbox trampoline, cleared environment), with the wallet
    // binary as the trampoline instead of this test binary.
    let launch = helper::Launch::new(helper::Mode::Dev, Some(repo()));
    let session = helper::Session::new().unwrap();
    let ports = helper::ports(&w.app.config);
    let cmd = launch.command(&session.0, &ports).unwrap();
    let mut real = Command::new(built("wallet"));
    real.args(cmd.get_args()).env_clear();
    for (k, v) in cmd.get_envs() {
        if let Some(v) = v {
            real.env(k, v);
        }
    }
    if let Some(d) = cmd.get_current_dir() {
        real.current_dir(d);
    }
    w.app.session = Some(session);
    let ready = w.app.last_ready.clone().unwrap();
    w.app.adopt(real, ready).unwrap();
    w.pump_until("the pipeline's hello", |a| a.caps().is_some());
    w
}

impl Wallet {
    /// The one question about an agent's plan (pipeline D131): it names the agent, and the user
    /// says yes.
    fn yes_to_the_agents_plan(&mut self) {
        self.pump_until("the question about the agent's plan", |a| {
            matches!(
                a.ask.as_ref().map(|q| &q.kind),
                Some(AskKind::Confirm { .. })
            )
        });
        let Some(AskKind::Confirm { question, .. }) = self.app.ask.as_ref().map(|q| &q.kind) else {
            unreachable!()
        };
        assert!(
            question.starts_with("Your agent e2e-agent asks for this"),
            "{question}"
        );
        self.app.ask_key(KeyCode::Char('y'));
    }

    fn pump_until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !done(&self.app) {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(ev) => self.app.handle(ev),
                Err(_) => panic!("waited for {what}; the wallet said: {:#?}", self.app.log),
            }
        }
    }

    /// Types `text` into the prompt box and presses Enter, as the user would.
    fn say(&mut self, text: &str) {
        for c in text.chars() {
            self.app.key(KeyEvent::from(KeyCode::Char(c))).unwrap();
        }
        self.app.key(KeyEvent::from(KeyCode::Enter)).unwrap();
        assert!(
            self.app.thinking,
            "the wallet sent no turn: {:#?}",
            self.app.log
        );
    }

    fn settled(&mut self, what: &str) {
        self.pump_until(what, |a| {
            !a.thinking && a.turn.is_none() && a.modal.is_none() && a.pending.is_empty()
        });
    }

    fn engine_prompt(&self) -> Option<&Prompt> {
        self.app.modal.as_ref().map(|m| &m.prompt)
    }

    fn type_secret(&mut self, s: &str) {
        for c in s.chars() {
            self.app.key(KeyEvent::from(KeyCode::Char(c))).unwrap();
        }
        self.app.key(KeyEvent::from(KeyCode::Enter)).unwrap();
    }

    fn click_button(&mut self, label: &str) {
        let backend = ratatui::backend::TestBackend::new(48, 16);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|f| self.app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let r = find_text(buf, buf.area, label).unwrap_or_else(|| panic!("missing {label}"));
        self.app.mouse_event(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: r.x,
            row: r.y,
            modifiers: KeyModifiers::NONE,
        });
    }

    /// Pumps until the agent's tool call returns.
    fn finish(&mut self, call: std::thread::JoinHandle<(Mcp, Value)>) -> (Mcp, Value) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !call.is_finished() {
            assert!(
                Instant::now() < deadline,
                "the agent got no answer: {:#?}",
                self.app.log
            );
            if let Ok(ev) = self.rx.recv_timeout(Duration::from_millis(100)) {
                self.app.handle(ev);
            }
        }
        call.join().unwrap()
    }
}

fn ready_to_run() -> bool {
    // Anvil from the other e2e test may still be letting go of the port.
    let deadline = Instant::now() + Duration::from_secs(5);
    while std::net::TcpListener::bind("127.0.0.1:8545").is_err() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    let python = repo().join(".venv/bin/python");
    let why = if std::net::TcpListener::bind("127.0.0.1:8545").is_err() {
        "something already listens on 127.0.0.1:8545, where the engine expects anvil (a demo?)"
    } else if !python.exists() {
        "no .venv (run `uv sync` in the repo)"
    } else if !helper::sandbox_available() {
        "this system has no pipeline sandbox (Landlock or Seatbelt)"
    } else {
        return true;
    };
    assert!(
        std::env::var("TEST_REQUIRE_TOOLS").as_deref() != Ok("1"),
        "{why}"
    );
    eprintln!("skipped: {why}");
    false
}

const PAY_ALICE: &str = r#"pay(payees=["alice"], amounts=["0.01"])"#;

#[test]
fn an_agents_plan_pays_on_anvil_and_every_refusal_holds() {
    let _one = ONE_CHAIN.lock().unwrap_or_else(|e| e.into_inner());
    if !ready_to_run() {
        return;
    }
    let home = std::env::temp_dir().join(format!("wallet-e2e-agent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let chain = start_chain(&home);
    let mut w = start_wallet(&chain, None);
    let alice_before = wei(&chain.url, ALICE);

    // 1. A new agent: the user is asked, says yes, approves the card with the keystore
    //    password; the payment is mined and the agent hears `sent`.
    let call = Mcp::start(&w.agent_socket).submit(PAY_ALICE, "send 0.01 eth to alice");
    w.pump_until("the question about the new agent", |a| {
        matches!(a.ask.as_ref().map(|q| &q.kind), Some(AskKind::Pair { .. }))
    });
    w.click_button("  Allow  ");
    w.yes_to_the_agents_plan();
    w.pump_until("the approval card", |a| {
        matches!(
            a.modal.as_ref().map(|m| &m.prompt),
            Some(Prompt::Approve { .. })
        )
    });
    for c in KEYSTORE_PASSWORD.chars() {
        w.app.key(KeyEvent::from(KeyCode::Char(c))).unwrap();
    }
    w.click_button("  Approve and sign  ");
    let (agent, r) = w.finish(call);
    assert_eq!(r["outcome"], "sent", "{r}");
    assert_eq!(r["results"], json!([{"intent": "pay", "code": "ok"}]));
    assert_eq!(
        wei(&chain.url, ALICE) - alice_before,
        10_000_000_000_000_000
    );

    // 2. Over alice's 0.05 cap: the engine asks for the policy password; the user cancels,
    //    the agent hears a fixed outcome and nothing is mined.
    let alice = wei(&chain.url, ALICE);
    let call = agent.submit(
        r#"pay(payees=["alice"], amounts=["0.08"])"#,
        "send 0.08 eth to alice",
    );
    w.yes_to_the_agents_plan();
    w.pump_until("the engine's question", |a| a.modal.is_some());
    assert!(
        matches!(w.engine_prompt(), Some(Prompt::Password { .. })),
        "{:?}",
        w.engine_prompt()
    );
    w.app.key(KeyEvent::from(KeyCode::Esc)).unwrap();
    let (agent, r) = w.finish(call);
    assert_eq!(r["outcome"], "cancelled", "{r}");
    assert_eq!(r["results"], json!([{"intent": "pay", "code": "declined"}]));
    assert_eq!(wei(&chain.url, ALICE), alice);

    // 3. An address only the agent wrote: the gate refuses it before the engine is asked.
    let stranger = wei(&chain.url, STRANGER);
    let call = agent.submit(
        &format!(r#"pay(payees=["{STRANGER}"], amounts=["0.01"])"#),
        "send 0.01 eth to alice",
    );
    let (_agent, r) = w.finish(call);
    assert_eq!(r["outcome"], "error", "{r}");
    assert!(
        r["message"].as_str().unwrap().starts_with("E_UNGROUNDED"),
        "{r}"
    );
    assert!(w.app.modal.is_none(), "no card for it");
    assert_eq!(wei(&chain.url, STRANGER), stranger);

    // 4. Another agent (another process, another key), and the user says no: it is refused,
    //    and nothing reaches the engine.
    let call = Mcp::start(&w.agent_socket).submit(PAY_ALICE, "send 0.01 eth to alice");
    w.pump_until("the question about the second agent", |a| a.ask.is_some());
    w.app.ask_key(KeyCode::Char('n'));
    let (_other, r) = w.finish(call);
    assert_eq!(r["outcome"], "cancelled", "{r}");
    assert_eq!(r["results"], json!([]), "{r}");
    assert!(w.app.modal.is_none());

    // 5. A third agent gives up while the user is being asked: a yes afterwards runs nothing.
    let alice = wei(&chain.url, ALICE);
    let third = Mcp::start(&w.agent_socket);
    let pid = third.child.0.id() as i32;
    let _call = third.submit(PAY_ALICE, "send 0.01 eth to alice");
    w.pump_until("the question about the third agent", |a| a.ask.is_some());
    // SAFETY: a signal to the MCP process this test started.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    std::thread::sleep(Duration::from_millis(300));
    w.app.ask_key(KeyCode::Char('y'));
    w.pump_until("the wallet settling", |a| {
        a.agent.is_none() && a.turn.is_none()
    });
    assert!(w.app.modal.is_none());
    assert_eq!(wei(&chain.url, ALICE), alice);
}

#[test]
fn typed_text_plans_pays_and_reads_on_anvil_and_the_model_sees_no_address() {
    let _one = ONE_CHAIN.lock().unwrap_or_else(|e| e.into_inner());
    if !ready_to_run() {
        return;
    }
    let home = std::env::temp_dir().join(format!("wallet-e2e-typed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let chain = start_chain(&home);
    let model = FakeModel::start();
    let mut w = start_wallet(&chain, Some(&model));

    // Applying the setting below Ask reaches the real, already-running pipeline.
    w.click_button("Filtering · Enhanced");
    w.app.key(KeyEvent::from(KeyCode::Right)).unwrap();
    w.app.key(KeyEvent::from(KeyCode::Enter)).unwrap();
    assert_eq!(w.app.config["safety"], "hard");
    let id = format!("w{}", w.app.n);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let ev =
            w.rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("the pipeline did not acknowledge document filtering");
        let applied = matches!(&ev, Ev::Pipe(_, Ok(FromPipe::Ok { re })) if *re == id);
        w.app.handle(ev);
        if applied {
            break;
        }
    }
    w.app.key(KeyEvent::from(KeyCode::Esc)).unwrap();

    // D224: fixed commands still go straight to the daemon with a model configured.
    crate::tests::type_in(&mut w.app, "/balance");
    w.settled("the slash balance");
    assert!(crate::tests::logged(&w.app, Who::Table, "Wallets"));
    assert_eq!(model.calls(), 0);

    for typed in [
        "/withdraw banana",
        "/history tomorrow",
        "/export nonsense",
        "/activity last banana",
    ] {
        crate::tests::type_in(&mut w.app, typed);
        assert!(w.app.log.last().unwrap().1.starts_with("Use "), "{typed}");
        assert!(
            w.app.pending.is_empty() && w.engine_prompt().is_none(),
            "{typed}"
        );
    }
    assert_eq!(model.calls(), 0);

    let mut seed = Seeder::connect(&chain.socket, Value::Null);
    for (amount, asset) in [("0.5", "ETH"), ("20", "USDT"), ("1.000001", "USDC")] {
        seed.submit(
            json!({"intent": "request", "wallet": "savings", "counterparty": "alice",
                          "amount": amount, "asset": asset}),
        );
    }
    crate::tests::type_in(&mut w.app, "/requests");
    w.settled("the payment request list");
    for amount in ["0.5 ETH", "20 USDT", "1.000001 USDC"] {
        assert!(crate::tests::logged(
            &w.app,
            Who::Wallet,
            &format!("{amount} into savings")
        ));
    }

    // 1. "send 0.01 eth to alice": the Planner's plan becomes one card; the user approves it
    //    with the keystore password and the payment is mined.
    let alice = wei(&chain.url, ALICE);
    model.plan(PAY_ALICE);
    w.say("send 0.01 eth to alice");
    w.pump_until("the approval card", |a| {
        matches!(
            a.modal.as_ref().map(|m| &m.prompt),
            Some(Prompt::Approve { .. })
        )
    });
    w.type_secret(KEYSTORE_PASSWORD);
    w.settled("the payment");
    assert_eq!(wei(&chain.url, ALICE) - alice, 10_000_000_000_000_000);
    assert_eq!(model.calls(), 1);

    // 2. A typed address reaches the model only as <ADDR_1> and comes back as the address:
    //    the card is for alice's address. The user declines it; nothing is mined.
    let alice = wei(&chain.url, ALICE);
    model.plan(r#"pay(payees=["<ADDR_1>"], amounts=["0.01"])"#);
    w.say(&format!("send 0.01 eth to {ALICE}"));
    w.pump_until("the engine's question", |a| a.modal.is_some());
    let card = format!("{:?}", w.engine_prompt());
    assert!(
        card.to_lowercase().contains(&ALICE.to_lowercase()),
        "{card}"
    );
    w.app.key(KeyEvent::from(KeyCode::Esc)).unwrap();
    w.settled("the declined card");
    assert_eq!(wei(&chain.url, ALICE), alice);

    // 3. An address only the model wrote: the gate refuses it; no card, nothing mined.
    let stranger = wei(&chain.url, STRANGER);
    model.plan(&format!(r#"pay(payees=["{STRANGER}"], amounts=["0.01"])"#));
    w.say("pay my landlord 0.01");
    w.settled("the refusal");
    assert!(
        w.app
            .log
            .iter()
            .any(|(who, t)| matches!(who, Who::Error) && t.contains("E_UNGROUNDED")),
        "{:#?}",
        w.app.log
    );
    assert_eq!(wei(&chain.url, STRANGER), stranger);

    // 4. A read: the engine's answer is shown, and it never goes back to a model.
    model.plan(r#"status(sections=["wallets"])"#);
    let before = (model.calls(), w.app.log.len());
    w.say("what's in my wallets");
    w.settled("the status answer");
    assert_eq!(
        model.calls(),
        before.0 + 1,
        "one Planner call, no second one with the result"
    );
    assert!(
        w.app.log[before.1..]
            .iter()
            .any(|(_, t)| t.contains("savings")),
        "{:#?}",
        w.app.log
    );

    crate::tests::type_in(&mut w.app, "/clear");
    assert!(w.app.log.is_empty());
    model.plan(r#"status(sections=["wallets"])"#);
    w.say("which wallets are saved after clearing the conversation?");
    w.settled("the first answer after /clear");
    let latest = model.seen.lock().unwrap().last().unwrap().to_lowercase();
    assert!(latest.contains("which wallets are saved after clearing"));
    assert!(!latest.contains("what's in my wallets"));

    // The compact history still reads the real daemon data when assistant reads are off.
    let history_at = w.app.log.len();
    w.app.run_command("deny reads");
    assert!(!w.app.assistant_reads);
    w.app.run_command("history");
    w.pump_until("typed history while assistant reads are off", |app| {
        app.log[history_at..]
            .iter()
            .any(|(who, _)| *who == Who::History)
    });
    w.app.nav.go(crate::Screen::Chat);
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(78, 25)).unwrap();
    terminal.draw(|f| w.app.draw(f)).unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(
        text.contains("Counterparty") && text.contains("0.01 ETH"),
        "{text}"
    );

    // The model never saw the address the user typed.
    let seen = model.seen.lock().unwrap().join("\n").to_lowercase();
    assert!(
        !seen.contains(&ALICE.to_lowercase()[2..]),
        "alice's address reached the model"
    );
    assert!(
        seen.contains("addr_1"),
        "the typed address was masked as <ADDR_1>"
    );
}

#[test]
fn missing_amount_asks_then_mines_only_the_approved_payment() {
    let _one = ONE_CHAIN.lock().unwrap_or_else(|e| e.into_inner());
    if !ready_to_run() {
        return;
    }
    let home = std::env::temp_dir().join(format!("wallet-e2e-clarify-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let chain = start_chain(&home);
    let model = FakeModel::start();
    let mut wallet = start_wallet(&chain, Some(&model));
    let nonce = || {
        cast(&["nonce", &chain.payer, "--rpc-url", &chain.url])
            .parse::<u64>()
            .unwrap()
    };
    let before_nonce = nonce();
    let before_balance = wei(&chain.url, ALICE);
    const QUESTION: &str = "How much ETH should I send to alice?";
    const MASKED_QUESTION: &str = "How much ETH should I send to <PAYEE_1>?";
    model.replies.lock().unwrap().push_back(
        json!({"kind": "chat", "reply": MASKED_QUESTION, "script": null, "schemas": null})
            .to_string(),
    );

    wallet.say("Send ETH to alice");
    wallet.settled("the question about the missing amount");
    assert!(crate::tests::logged(&wallet.app, Who::Model, QUESTION));
    assert!(wallet.engine_prompt().is_none());
    assert_eq!(nonce(), before_nonce);
    assert_eq!(wei(&chain.url, ALICE), before_balance);

    model.plan(PAY_ALICE);
    wallet.say("0.01 ETH");
    wallet.pump_until("the clarified payment's approval card", |app| {
        matches!(
            app.modal.as_ref().map(|modal| &modal.prompt),
            Some(Prompt::Approve { .. })
        )
    });
    assert_eq!(
        nonce(),
        before_nonce,
        "clarification alone cannot submit a payment"
    );
    assert_eq!(wei(&chain.url, ALICE), before_balance);
    wallet.type_secret(KEYSTORE_PASSWORD);
    wallet.settled("the clarified and approved payment");

    const AMOUNT: u128 = 10_000_000_000_000_000;
    assert_eq!(nonce(), before_nonce + 1);
    assert_eq!(wei(&chain.url, ALICE) - before_balance, AMOUNT);
    let block: Value = serde_json::from_str(&cast(&[
        "rpc",
        "eth_getBlockByNumber",
        "latest",
        "true",
        "--rpc-url",
        &chain.url,
    ]))
    .unwrap();
    let transactions = block["transactions"]
        .as_array()
        .expect("block transactions");
    assert_eq!(transactions.len(), 1);
    let tx = &transactions[0];
    assert_eq!(
        tx["from"].as_str().unwrap().to_lowercase(),
        chain.payer.to_lowercase()
    );
    assert_eq!(
        tx["to"].as_str().unwrap().to_lowercase(),
        ALICE.to_lowercase()
    );
    assert_eq!(tx["value"], json!(format!("{AMOUNT:#x}")));

    let requests = model.seen.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0].contains("Send ETH to <PAYEE_1>"),
        "the Planner did not receive the initial request"
    );
    assert!(
        requests[1].contains(MASKED_QUESTION),
        "follow-up lost the clarification"
    );
    assert!(
        requests[1].contains("0.01 ETH"),
        "follow-up lost the clarified amount"
    );
}
