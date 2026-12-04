//! tier: integration
//! blocks: PE-SEND, PE-DAEMON
//!
//! Networks and RPC providers on the daemon (D92), over its socket: a provider whose chain ID
//! isn't the network's is refused when added and when picked, an unpinned network is
//! refused, presets can't be removed, and switching network changes the chain the next
//! request uses. A second anvil started with `--chain-id 11155111` stands in for Sepolia.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use engine_proto::{Answer, FromEngine, Prompt, Query, ToEngine};
use policy_engine::types::Network;
use policy_engine::{daemon, password, store};
use serde_json::{Value, json};

const POLICY_PASSWORD: &str = "policy-pass-1";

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

fn start_anvil(chain_id: u64) -> (Anvil, String) {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let child = Command::new("anvil")
        .args(["--port", &port.to_string(), "--silent"])
        .args(["--chain-id", &chain_id.to_string()])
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

    fn send(&mut self, m: impl FnOnce(String) -> ToEngine) -> FromEngine {
        self.n += 1;
        let m = m(format!("c{}", self.n));
        self.w.write_all(&engine_proto::line(&m)).unwrap();
        let mut line = String::new();
        self.r.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"))
    }

    /// A `network` intent (D135: the `admin` network ops are gone). A confirm is answered
    /// yes and a password prompt with the policy password, so this returns the `done`.
    fn net(
        &mut self,
        action: &str,
        network: &str,
        rpc: Option<&str>,
        url: Option<&str>,
    ) -> FromEngine {
        let mut request = json!({"intent": "network", "requested_at": now(),
            "action": action, "network": network});
        if let Some(r) = rpc {
            request["rpc"] = json!(r);
        }
        if let Some(u) = url {
            request["url"] = json!(u);
        }
        let mut m = self.send(|id| ToEngine::Submit {
            id,
            request,
            attachments: vec![],
        });
        loop {
            m = match &m {
                FromEngine::Prompt {
                    id: re,
                    prompt: Prompt::Confirm { .. },
                    ..
                } => {
                    let re = re.clone();
                    self.send(|id| ToEngine::Answer {
                        id,
                        re,
                        answer: Answer::Yes,
                    })
                }
                FromEngine::Prompt {
                    prompt: Prompt::Password { .. },
                    ..
                } => self.password(&m),
                _ => return m,
            };
        }
    }

    /// Answers a password prompt with the policy password.
    fn password(&mut self, p: &FromEngine) -> FromEngine {
        let FromEngine::Prompt { id: re, .. } = p else {
            panic!("expected a prompt, got {p:?}");
        };
        let re = re.clone();
        self.send(|id| ToEngine::Answer {
            id,
            re,
            answer: Answer::Secret {
                secret: POLICY_PASSWORD.into(),
            },
        })
    }

    fn ready(&mut self) -> (String, u64, String, Vec<engine_proto::NetworkRpcs>) {
        match self.send(|id| ToEngine::Hello {
            id,
            version: engine_proto::VERSION,
        }) {
            FromEngine::Ready {
                network,
                chain_id,
                rpc,
                networks,
                ..
            } => (network, chain_id, rpc, networks),
            other => panic!("expected ready, got {other:?}"),
        }
    }

    fn caps_chain(&mut self) -> u64 {
        let (ok, code, data) = done(self.send(|id| ToEngine::Query {
            id,
            query: Query::Caps,
        }));
        assert!(ok, "{code}");
        data["chain_id"].as_u64().unwrap()
    }
}

fn done(m: FromEngine) -> (bool, String, Value) {
    match m {
        FromEngine::Done { ok, code, data, .. } => (ok, code, data),
        other => panic!("expected done, got {other:?}"),
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn code(m: FromEngine) -> String {
    done(m).1
}

#[test]
fn networks_and_providers() {
    let home = TempDir(std::env::temp_dir().join(format!("pe-networks-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&home.0);
    std::fs::create_dir_all(&home.0).unwrap();
    let (_anvil, anvil_url) = start_anvil(31_337);
    let (_fake_sepolia, sepolia_url) = start_anvil(11_155_111);

    let store_path = home.0.join("state/store.json");
    {
        let mut s = store::Store::open(&store_path).unwrap();
        s.data.password_hash = Some(password::hash(&store_path, POLICY_PASSWORD).unwrap());
        s.data.pipeline_reads = true;
        s.save().unwrap();
    }
    let socket = home.0.join("run/engine.sock");
    let ctx = daemon::Ctx {
        net: Network {
            name: "anvil",
            chain_id: 31337,
            rpc_url: anvil_url.clone(),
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

    // Until the user picks, the daemon is on the network it started on, through that URL.
    let (network, chain_id, rpc, networks) = c.ready();
    assert_eq!(
        (network.as_str(), chain_id, rpc.as_str()),
        ("anvil", 31337, "startup")
    );
    let names: Vec<&str> = networks.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["sepolia", "ephemery", "hoodi", "anvil"]);
    assert_eq!(networks[3].rpcs, ["startup", "local"]);
    assert_eq!(c.caps_chain(), 31337);

    // Unpinned networks are refused, before any password.
    assert_eq!(code(c.net("use", "mainnet", None, None)), "bad_request");
    assert_eq!(
        code(c.net("add_rpc", "mainnet", Some("x"), Some(&sepolia_url))),
        "bad_request"
    );

    // A provider on the wrong chain is refused at `rpc_add`, after the password: nothing saved.
    let (ok, code_, _) = done(c.net("add_rpc", "sepolia", Some("wrong"), Some(&anvil_url)));
    assert!(!ok && code_ == "bad_rpc", "{code_}");
    assert!(store::load(&store_path).unwrap().rpcs.is_empty());
    // A URL that isn't http(s) never gets that far.
    assert_eq!(
        code(c.net("add_rpc", "sepolia", Some("ftp"), Some("ftp://x"))),
        "bad_request"
    );

    // The right chain is added; the URL's path never comes back.
    let secret = format!("{sepolia_url}/SECRETKEY");
    let m = c.net("add_rpc", "sepolia", Some("Local Sepolia"), Some(&secret));
    let FromEngine::Done {
        code: got, message, ..
    } = &m
    else {
        panic!("expected done, got {m:?}");
    };
    // anvil answers 404 on any path.
    assert_eq!(got, "bad_rpc");
    assert!(!message.contains("SECRETKEY"), "{message}");
    let (ok, code_, _) = done(c.net(
        "add_rpc",
        "sepolia",
        Some("Local Sepolia"),
        Some(&sepolia_url),
    ));
    assert!(ok, "{code_}");

    // Picking a provider checks its chain too: one saved on the wrong chain (a hand edit, or
    // a provider that moved) is refused and nothing changes.
    {
        let mut s = store::Store::open(&store_path).unwrap();
        s.data.rpcs.push(store::Rpc {
            network: "sepolia".into(),
            name: "moved".into(),
            url: anvil_url.clone(),
        });
        s.save().unwrap();
    }
    assert_eq!(
        code(c.net("use", "sepolia", Some("moved"), None)),
        "bad_rpc"
    );
    assert_eq!(
        code(c.net("use", "sepolia", Some("nobody"), None)),
        "not_found"
    );
    assert_eq!(store::load(&store_path).unwrap().active, None);

    // Presets can't be removed.
    for (network, name) in [("sepolia", "publicnode"), ("anvil", "startup")] {
        assert_eq!(
            code(c.net("remove_rpc", network, Some(name), None)),
            "bad_request"
        );
    }

    // Calibrating measures the active network only.
    assert_eq!(
        code(c.net("calibrate", "sepolia", None, None)),
        "bad_request"
    );

    // Switching: the next request runs on the new chain, through the picked provider.
    let (ok, _, data) = done(c.net("use", "Sepolia", Some("local sepolia"), None));
    assert!(ok);
    assert_eq!(data["chain_id"], 11_155_111);
    let (network, chain_id, rpc, _) = c.ready();
    assert_eq!(
        (network.as_str(), chain_id, rpc.as_str()),
        ("sepolia", 11_155_111, "local sepolia")
    );
    assert_eq!(c.caps_chain(), 11_155_111);

    // Back to anvil, which still goes through the URL the daemon started with.
    assert!(done(c.net("use", "anvil", None, None)).0);
    assert_eq!(c.caps_chain(), 31337);
    assert_eq!(c.ready().2, "startup");

    // The `network` intent: a confirm with names the engine checked, then the same switch.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let submit = |c: &mut Client, request: Value, answer: Answer| {
        let p = c.send(|id| ToEngine::Submit {
            id,
            request,
            attachments: vec![],
        });
        let FromEngine::Prompt { id: re, prompt, .. } = &p else {
            return p;
        };
        assert!(
            matches!(prompt, engine_proto::Prompt::Confirm { .. }),
            "{prompt:?}"
        );
        let re = re.clone();
        c.send(|id| ToEngine::Answer { id, re, answer })
    };
    let use_sepolia = serde_json::json!({"intent": "network", "requested_at": now,
        "action": "use", "network": "sepolia", "rpc": "local sepolia"});
    assert_eq!(
        code(submit(&mut c, use_sepolia.clone(), Answer::No)),
        "declined"
    );
    assert_eq!(c.caps_chain(), 31337);
    let (ok, code_, data) = done(submit(&mut c, use_sepolia, Answer::Yes));
    assert!(ok, "{code_}");
    assert_eq!(data["chain_id"], 11_155_111);
    assert_eq!(c.caps_chain(), 11_155_111);
    // Reads name the active network and its provider.
    let (ok, _, context) = done(c.send(|id| ToEngine::Query {
        id,
        query: Query::Context,
    }));
    assert!(ok);
    assert_eq!(
        (context["network"].as_str(), context["rpc"].as_str()),
        (Some("sepolia"), Some("local sepolia"))
    );
    assert_eq!(context["networks"].as_array().unwrap().len(), 4);
    let status =
        serde_json::json!({"intent": "status", "requested_at": now, "sections": ["settings"]});
    let (ok, code_, status) = done(c.send(|id| ToEngine::Submit {
        id,
        request: status,
        attachments: vec![],
    }));
    assert!(ok, "{code_}");
    assert_eq!(status["settings"]["rpc"], "local sepolia");
    let nobody = serde_json::json!({"intent": "network", "requested_at": now,
        "action": "use", "network": "sepolia", "rpc": "nobody"});
    assert_eq!(code(submit(&mut c, nobody, Answer::Yes)), "not_found");
    // A preset is refused before any confirm.
    let preset = serde_json::json!({"intent": "network", "requested_at": now,
        "action": "remove_rpc", "network": "sepolia", "rpc": "publicnode"});
    assert_eq!(code(submit(&mut c, preset, Answer::Yes)), "bad_request");
    // A switch is never a sequence step: the later steps would run on the old network.
    let back = serde_json::json!({"intent": "network", "requested_at": now,
        "action": "use", "network": "anvil"});
    let steps = vec![engine_proto::Step {
        request: back.clone(),
        attachments: vec![],
    }];
    assert_eq!(
        code(c.send(|id| ToEngine::Sequence { id, steps })),
        "bad_request"
    );
    assert!(done(submit(&mut c, back, Answer::Yes)).0);
    assert_eq!(c.caps_chain(), 31337);

    // Removing the picked provider drops the pick; sepolia goes back to its first preset.
    assert!(done(c.net("remove_rpc", "sepolia", Some("local sepolia"), None)).0);
    let d = store::load(&store_path).unwrap();
    assert!(d.active.unwrap().rpc.is_empty());
    let nets = c.ready().3;
    assert_eq!(nets[0].rpc, "publicnode");
    assert_eq!(nets[0].rpcs, ["publicnode", "moved"]);
}
