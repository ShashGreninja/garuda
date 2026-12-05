//! tier: integration
//! blocks: PE-DAEMON, PE-POLICY, PE-SEND, PE-HIST
//!
//! USDT (D188). USDT payments end to end on `anvil`, driven over the daemon's socket
//! like the wallet: TestUSDT is planted at the address the engine pins for anvil, the payer
//! gets test USDT, then payee caps in USDT (set with the ETH and USDC ones), a payment, the weekly USDT cap and its password,
//! a payment that the USDT balance can't cover, several payees (one transfer each, no batch),
//! USDT and ETH in one request,
//! a payment request with an ERC-20 link, `status` balances and caps, and the history.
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
use engine_proto::{Answer, CardToken, FromEngine, LogFormat, Prompt, Query, ToEngine};
use policy_engine::cast::{TEST_USDT_RUNTIME, USDT_ANVIL};
use policy_engine::types::Network;
use policy_engine::{daemon, store};
use serde_json::{Value, json};

const KEYSTORE_PASSWORD: &str = "keystore-pass-1";
const POLICY_PASSWORD: &str = "policy-pass-1";
/// anvil's dev accounts 1-3 (no key is used: they only receive).
const KABIR: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
const RIYA: &str = "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC";
const OTHER: &str = "0x90F79bf6EB2c4f870365E785982E1f101E93b906";
/// anvil's dev account 0, unlocked on anvil: mints the test USDT (`--unlocked`, no key).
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

/// `who`'s USDT in atomic units (6 decimals).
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

/// USDT amount -> atomic units.
fn units(whole: u64) -> U256 {
    U256::from(whole * 1_000_000)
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
        s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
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

    fn query(&mut self, query: Query) -> FromEngine {
        let id = self.id();
        self.send(&ToEngine::Query { id, query });
        self.recv()
    }

    fn answer(&mut self, p: &FromEngine, answer: Answer) -> FromEngine {
        let FromEngine::Prompt { id: re, .. } = p else {
            panic!("expected a prompt, got {p:?}");
        };
        let id = self.id();
        let re = re.clone();
        self.send(&ToEngine::Answer { id, re, answer });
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

fn pay_usdt(payees: &[&str], amounts: &[&str]) -> Value {
    json!({
        "intent": "pay", "payer": "savings", "payees": payees, "amounts": amounts,
        "assets": vec!["USDT"; payees.len()], "tags": vec!["food"; payees.len()],
    })
}

#[test]
fn usdt_end_to_end() {
    let home = TempDir(std::env::temp_dir().join(format!("pe-usdt-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&home.0);
    std::fs::create_dir_all(&home.0).unwrap();
    // SAFETY: the only test in this binary; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("HOME", &home.0) };
    let (_anvil, url) = start_anvil();

    // TestUSDT at the pinned anvil address, as scripts/demo.sh plants it.
    let usdt_addr = USDT_ANVIL.to_string();
    cast(&[
        "rpc",
        "anvil_setCode",
        &usdt_addr,
        TEST_USDT_RUNTIME.trim(),
        "--rpc-url",
        &url,
    ]);
    assert_eq!(
        cast(&["call", &usdt_addr, "symbol()(string)", "--rpc-url", &url]),
        "\"USDT\""
    );

    // The payer's keystore, where the daemon looks for it, with 1 ETH for gas and 100 USDT.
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
    let file = std::fs::read_dir(&mine)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::copy(&file, keystores.join("savings")).unwrap();
    // Foundry writes keystores readable by everyone; the engine signs only from a private
    // one (D225).
    std::fs::set_permissions(
        keystores.join("savings"),
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .unwrap();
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
    assert_eq!(usdt(&url, &payer_s), units(100));

    // The policy password, the wallet and reads, set the way an installed engine has them.
    let store_path = home.0.join("state/store.json");
    {
        let mut s = store::Store::open(&store_path).unwrap();
        s.data.password_hash =
            Some(policy_engine::password::hash(&store_path, POLICY_PASSWORD).unwrap());
        s.data.payers.push(store::Payer {
            name: "savings".into(),
            address: payer,
            account: "savings".into(),
            locked: false,
            ledger: None,
        });
        s.data.pipeline_reads = true;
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

    // kabir, with USDT caps of 25 per payment and 40 a week. Each cap kind is set in ETH,
    // USDC and USDT together (D187, D188); adding a payee needs the password.
    let p = c.submit(json!({"intent": "directory", "changes": [
        {"change": "payee_add", "name": "kabir", "address": KABIR,
         "tx_cap": "1", "usdc_tx_cap": "25", "usdt_tx_cap": "25",
         "weekly_cap": "2", "usdc_weekly_cap": "40", "usdt_weekly_cap": "40"},
        {"change": "tag_add", "name": "food"}
    ]}));
    let Prompt::Confirm { lines } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(
        lines[0]
            .text
            .contains("per-tx cap 1 ETH / 25 USDC / 25 USDT")
            && lines[0]
                .text
                .contains("weekly cap 2 ETH / 40 USDC / 40 USDT"),
        "{lines:?}"
    );
    let p = c.answer(&p, Answer::Yes);
    assert!(done(c.answer(&p, secret(POLICY_PASSWORD))).0);

    // What the model is told: this network has USDC and USDT.
    let (_, _, ctxv, _) = done(c.query(Query::Context));
    assert_eq!(ctxv["assets"], json!(["ETH", "USDC", "USDT"]));
    // status: the USDT balance beside ETH.
    let (ok, _, status, _) =
        done(c.submit(json!({"intent": "status", "sections": ["wallets", "caps"]})));
    assert!(ok, "{status}");
    assert_eq!(status["wallets"][0]["balances"]["USDT"], json!("100"));
    assert_eq!(
        status["caps"]["payees"][0]["tokens"]["USDT"]["tx_cap"],
        json!("25")
    );

    // "pay kabir 20 dollars in usdt for dinner": the card is in USDT, gas in ETH.
    let eth_before = eth(&url, &payer_s);
    let p = c.submit(pay_usdt(&["kabir"], &["20"]));
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert_eq!(
        card.tokens,
        [CardToken {
            asset: "USDT".into(),
            total: "20".into(),
            balance: "100".into(),
        }]
    );
    assert_eq!(card.payments[0].asset, "USDT");
    assert_eq!(card.payments[0].amount_eth, "20");
    assert_eq!(card.payments[0].tx_cap_eth.as_deref(), Some("25"));
    assert_eq!(card.payments[0].weekly_cap_eth.as_deref(), Some("40"));
    assert_eq!(card.payments[0].week_total_eth, "20");
    assert!(!card.payments[0].over_cap);
    assert_eq!(card.total_eth, "0", "no ETH is paid");
    assert!(
        card.notes.iter().any(|n| n.contains("Gas is paid in ETH")),
        "{:?}",
        card.notes
    );
    let (ok, code, data, message) = done(c.answer(&p, secret(KEYSTORE_PASSWORD)));
    assert!(ok, "{code}: {message} {data}");
    assert_eq!(data["txs"][0]["status"], "sent");
    let summary = data["txs"][0]["summary"].as_str().unwrap();
    assert!(summary.contains("20 USDT"), "{summary}");
    assert!(
        summary.contains("20 USDT of the 40 USDT weekly cap left"),
        "{summary}"
    );
    assert_eq!(usdt(&url, KABIR), units(20));
    assert_eq!(usdt(&url, &payer_s), units(80));
    // Only gas left in ETH: kabir's ETH balance didn't move by any USDT-sized amount.
    let gas = eth_before - eth(&url, &payer_s);
    assert!(
        gas > U256::ZERO && gas < U256::from(10u64).pow(U256::from(16u64)),
        "{gas}"
    );

    // Over the per-payment USDT cap: the policy password, then the card.
    let p = c.submit(pay_usdt(&["kabir"], &["26"]));
    let Prompt::Password { details, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(
        details
            .iter()
            .any(|d| d.contains("26 USDT against a per-payment cap of 25 USDT")),
        "{details:?}"
    );
    let p = c.answer(&p, secret(POLICY_PASSWORD));
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(card.payments[0].over_cap);
    assert!(done(c.answer(&p, Answer::No)).1 == "declined");
    assert_eq!(usdt(&url, KABIR), units(20), "declined: nothing moved");

    // More than the wallet's USDT: refused before any prompt.
    let (ok, code, _, message) = done(c.submit(pay_usdt(&[RIYA], &["81"])));
    assert!(!ok);
    assert_eq!(code, "preflight_failed");
    assert!(message.contains("80 USDT"), "{message}");

    // Several payees: one transfer each, never a batch, so no batching prompt.
    let p = c.submit(pay_usdt(&[RIYA, OTHER], &["1.5", "2"]));
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("expected the card with no mode prompt, got {p:?}")
    };
    assert_eq!(card.tokens[0].total, "3.5");
    assert!(
        card.notes.iter().any(|n| n.contains("its own transaction")),
        "{:?}",
        card.notes
    );
    let (ok, _, data, message) = done(c.answer(&p, secret(KEYSTORE_PASSWORD)));
    assert!(ok, "{message} {data}");
    assert_ne!(data["txs"][0]["tx_hash"], data["txs"][1]["tx_hash"]);
    assert_eq!(usdt(&url, RIYA), U256::from(1_500_000u64));
    assert_eq!(usdt(&url, OTHER), units(2));

    // An ETH payment to kabir doesn't count toward his USDT week, nor USDT toward ETH.
    let p = c.submit(
        json!({"intent": "pay", "payer": "savings", "payees": ["kabir"], "amounts": ["0.01"]}),
    );
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(card.tokens.is_empty());
    assert_eq!(card.payments[0].week_total_eth, "0.01");
    assert_eq!(card.payments[0].tx_cap_eth.as_deref(), Some("1"));
    assert!(done(c.answer(&p, secret(KEYSTORE_PASSWORD))).0);

    // The USDT week: 20 sent, 21 more is over the 40 weekly cap.
    let p = c.submit(pay_usdt(&["kabir"], &["21"]));
    let Prompt::Password { details, .. } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(
        details
            .iter()
            .any(|d| d.contains("41 USDT against a weekly cap of 40 USDT")),
        "{details:?}"
    );
    assert_eq!(done(c.answer(&p, Answer::No)).1, "declined");

    // USDT and ETH in one request (D187): one card, each payment its own transaction.
    let mixed = json!({"intent": "pay", "payer": "savings", "payees": ["kabir", RIYA],
        "amounts": ["1", "0.001"], "assets": ["USDT", "ETH"]});
    let p = c.submit(mixed);
    let Prompt::Approve { card, .. } = prompt(&p) else {
        panic!("expected the card with no mode prompt, got {p:?}")
    };
    assert_eq!(card.total_eth, "0.001");
    assert_eq!(card.tokens[0].total, "1");
    assert_eq!(done(c.answer(&p, Answer::No)).1, "declined");

    // Refused shapes: a token the engine doesn't list, too many decimals for USDT.
    let dai = json!({"intent": "pay", "payer": "savings", "payees": ["kabir"],
        "amounts": ["1"], "assets": ["DAI"]});
    assert_eq!(done(c.submit(dai)).1, "unsupported");
    let (_, code, _, message) = done(c.submit(pay_usdt(&["kabir"], &["0.0000001"])));
    assert_eq!(code, "bad_request");
    assert!(message.contains("more than 6 decimals"), "{message}");
    // Recurring payments stay ETH.
    let recurring = json!({"intent": "recurring", "payer": "savings", "payees": ["kabir"],
        "amounts": ["1"], "starts": ["2099-01-01"], "every": ["week"], "counts": [2],
        "caps": ["1"], "assets": ["USDT"]});
    assert_eq!(done(c.submit(recurring)).1, "unsupported");

    // A payment request in USDT: an EIP-681 link to the token's transfer.
    let p = c.submit(
        json!({"intent": "request", "wallet": "savings", "counterparty": "kabir",
        "amount": "12.5", "asset": "USDT"}),
    );
    let Prompt::Confirm { lines } = prompt(&p) else {
        panic!("{p:?}")
    };
    assert!(
        lines[0].text.contains("Request 12.5 USDT on anvil"),
        "{lines:?}"
    );
    let (ok, _, data, _) = done(c.answer(&p, Answer::Yes));
    assert!(ok);
    assert_eq!(data["asset"], "USDT");
    assert_eq!(data["amount"], "12.5");
    assert_eq!(data["amount_eth"], Value::Null);
    assert_eq!(
        data["uri"],
        format!(
            "ethereum:{}@31337/transfer?address={}&uint256=12500000",
            USDT_ANVIL, payer
        )
    );
    let (_, _, ctxv, _) = done(c.query(Query::Context));
    assert!(
        ctxv["requests"][0].as_str().unwrap().contains("12.5 USDT"),
        "{ctxv}"
    );

    // History: the USDT rows say USDT, their total cost is gas only, and the caps read
    // shows the week in USDT.
    let (_, _, rows, _) = done(c.query(Query::Log {
        since: None,
        until: None,
        month: None,
        tags: vec![],
        payee: Some("kabir".into()),
        status: Some("sent".into()),
        limit: 0,
        format: LogFormat::Rows,
        direction: None,
    }));
    let rows = rows.as_array().unwrap();
    let shown: Vec<&str> = rows
        .iter()
        .map(|r| r["amountDisplay"].as_str().unwrap())
        .collect();
    assert!(
        shown.contains(&"20 USDT") && shown.contains(&"0.01 ETH"),
        "{shown:?}"
    );
    let usdt_row = rows
        .iter()
        .find(|r| r["amountDisplay"] == "20 USDT")
        .unwrap();
    assert_eq!(usdt_row["assetType"], "erc20");
    assert_eq!(usdt_row["tokenSymbol"], "USDT");
    assert_eq!(usdt_row["totalCostWei"], usdt_row["gasCostWei"]);
    let (_, _, status, _) = done(c.submit(json!({"intent": "status", "sections": ["caps"]})));
    let kabir = &status["caps"]["payees"][0];
    assert_eq!(kabir["tokens"]["USDT"]["week_total"], json!("20"));
    assert_eq!(kabir["tokens"]["USDT"]["weekly_left"], json!("20"));
    assert_eq!(kabir["week_total_eth"], json!("0.01"));
    // The ledger records the asset of each payment.
    let s: Value = serde_json::from_slice(&std::fs::read(&store_path).unwrap()).unwrap();
    let assets: Vec<Value> = s["ledger"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["asset"].clone())
        .collect();
    assert!(
        assets.contains(&json!("USDT")) && assets.contains(&Value::Null),
        "{assets:?}"
    );
}
