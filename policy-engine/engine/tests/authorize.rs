//! tier: integration
//! D158: `authorize`, the policy password for a money move the wallet runs itself (zkAPI).
//! The daemon over its socket, as the wallet drives it: the usual `password` prompt with the
//! client's reason and lines (cleaned and cut), a right password, a wrong one, cancel, the
//! shared lock-out (D90), and `no_password` before one is set. No chain is touched.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use engine_proto::{Answer, FromEngine, Prompt, ToEngine};
use policy_engine::daemon;
use policy_engine::types::Network;
use serde_json::Value;

const POLICY_PASSWORD: &str = "policy-pass-1";

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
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
        s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        Client {
            r: BufReader::new(s.try_clone().unwrap()),
            w: s,
            n: 0,
        }
    }

    fn send(&mut self, m: &ToEngine) {
        self.w.write_all(&engine_proto::line(m)).unwrap();
    }

    fn recv(&mut self) -> FromEngine {
        let mut line = String::new();
        self.r.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"))
    }

    fn authorize(&mut self, reason: &str, details: Vec<String>) -> FromEngine {
        self.n += 1;
        let id = format!("a{}", self.n);
        self.send(&ToEngine::Authorize {
            id,
            reason: reason.into(),
            details,
        });
        self.recv()
    }

    fn answer(&mut self, p: &FromEngine, answer: Answer) -> FromEngine {
        let FromEngine::Prompt { id: re, .. } = p else {
            panic!("expected a prompt, got {p:?}");
        };
        self.n += 1;
        let id = format!("a{}", self.n);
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
        FromEngine::Done { ok, code, data, .. } => (ok, code, data),
        other => panic!("expected done, got {other:?}"),
    }
}

fn hash(home: &Path) -> Option<String> {
    policy_engine::store::Store::open(&home.join("state/store.json"))
        .unwrap()
        .data
        .password_hash
}

#[test]
fn authorize_asks_the_policy_password_and_nothing_else() {
    let home = TempDir(std::env::temp_dir().join(format!("pe-authorize-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&home.0);
    std::fs::create_dir_all(&home.0).unwrap();
    // SAFETY: the only test in this binary; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("HOME", &home.0) };
    let socket = home.0.join("run/engine.sock");
    let ctx = daemon::Ctx {
        net: Network {
            name: "anvil",
            chain_id: 31337,
            // Never reached: `authorize` touches no chain.
            rpc_url: "http://127.0.0.1:9".into(),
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

    // No password yet: refused, never set by the client (BUG-12).
    let (ok, code, _) = done(c.authorize("approve a deposit", vec![]));
    assert!(!ok);
    assert_eq!(code, "no_password");

    {
        let mut store =
            policy_engine::store::Store::open(&home.0.join("state/store.json")).unwrap();
        use argon2::password_hash::PasswordHasher;
        let legacy = argon2::Argon2::default()
            .hash_password(POLICY_PASSWORD.as_bytes())
            .unwrap()
            .to_string();
        store.data.password_hash = Some(legacy);
        store.save().unwrap();
    }
    let before = hash(&home.0);

    // The prompt carries the reason (prefixed, cleaned) and the client's lines, cut.
    let mut lines: Vec<String> = (0..20).map(|i| format!("line {i}")).collect();
    lines[0] = format!("Deposit: 0.01 ETH\u{1b}[31m{}", "x".repeat(300));
    let p = c.authorize("approve a deposit\nsecond line", lines);
    let FromEngine::Prompt {
        prompt:
            Prompt::Password {
                reason,
                details,
                wrong_tries,
                ..
            },
        ..
    } = &p
    else {
        panic!("expected a password prompt, got {p:?}");
    };
    assert_eq!(reason, "zkAPI: approve a depositsecond line");
    assert_eq!(*wrong_tries, 0);
    assert_eq!(details.len(), 16);
    assert!(
        details[0].starts_with("Deposit: 0.01 ETH[31m"),
        "{}",
        details[0]
    );
    assert!(!details[0].contains('\u{1b}'));
    assert_eq!(details[0].chars().count(), 200);

    // A wrong one is asked again; the right one authorizes, and a legacy hash is upgraded
    // and saved (D104).
    let p = c.answer(&p, secret("wrong-1"));
    assert!(
        matches!(
            &p,
            FromEngine::Prompt {
                prompt: Prompt::Password { wrong_tries: 1, .. },
                ..
            }
        ),
        "{p:?}"
    );
    let (ok, code, data) = done(c.answer(&p, secret(POLICY_PASSWORD)));
    assert!(ok, "{code}");
    assert_eq!(data["authorized"], true);
    assert_ne!(
        hash(&home.0),
        before,
        "the legacy hash is re-hashed and saved"
    );

    // Cancel declines.
    let p = c.authorize("approve a withdrawal", vec!["Withdraw: all".into()]);
    let (ok, code, _) = done(c.answer(&p, Answer::Cancel));
    assert!(!ok);
    assert_eq!(code, "declined");

    // Three wrong ones lock, and the lock holds for the next request of any kind (D90).
    let p = c.authorize("approve a return", vec![]);
    let p = c.answer(&p, secret("wrong-1"));
    let p = c.answer(&p, secret("wrong-2"));
    let (ok, code, _) = done(c.answer(&p, secret("wrong-3")));
    assert!(!ok);
    assert_eq!(code, "locked");
    let (_, code, _) = done(c.authorize("approve a top up", vec![]));
    assert_eq!(code, "locked");
    std::fs::remove_file(home.0.join("state/tries.json")).unwrap();

    // Once cleared, a right password works again.
    let p = c.authorize("approve a top up", vec![]);
    let (ok, _, _) = done(c.answer(&p, secret(POLICY_PASSWORD)));
    assert!(ok);
}
