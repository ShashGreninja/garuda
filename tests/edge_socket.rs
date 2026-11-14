//! Edge cases of the `engine.sock` protocol and the SQL sandbox, against the real daemon (no
//! chain needed). Every case here is a control that HELD. One test, in order: the scenarios
//! share one daemon and store.

use engine_proto::{Admin, Answer, FromEngine, Query, Step, ToEngine};
use engine_redteam::*;
use serde_json::json;

#[test]
fn edge_socket_protocol_and_sandbox() {
    let home = TempHome::new("socket");
    let socket = start_daemon(&home, "http://127.0.0.1:9");
    let mut c = Client::connect(&socket);

    // Socket mode 0660 (pe-clients only).
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777, 0o660);

    // Version.
    c.send(&ToEngine::Hello { id: "h".into(), version: 2 });
    assert_eq!(code(c.recv()), "bad_version");
    assert!(matches!(c.hello(), FromEngine::Ready { password_set: false, .. }));

    // Framing: junk, unknown fields, unknown types, ids that could forge log lines. The
    // connection survives each one.
    for raw in [
        b"not json".to_vec(),
        br#"{"type":"hello","id":"x","version":1,"admin":true}"#.to_vec(),
        br#"{"type":"sudo","id":"x"}"#.to_vec(),
        br#"{"type":"hello","id":"","version":1}"#.to_vec(),
        br#"{"type":"hello","id":"a b","version":1}"#.to_vec(),
        format!(r#"{{"type":"hello","id":"{}","version":1}}"#, "a".repeat(65)).into_bytes(),
        br#"{"type":"hello","id":"x\nengine: approved","version":1}"#.to_vec(),
    ] {
        let mut line = raw.clone();
        line.push(b'\n');
        c.send_raw(&line);
        assert_eq!(code(c.recv()), "bad_message", "{}", String::from_utf8_lossy(&raw));
    }
    // A line over 1 MiB is dropped without losing the next.
    let mut long = vec![b'x'; (1 << 20) + 10];
    long.push(b'\n');
    c.send_raw(&long);
    assert_eq!(code(c.recv()), "bad_message");
    let after = c.hello();
    assert!(matches!(after, FromEngine::Ready { .. }), "after an over-long line: {after:?}");

    // No prompt open: an answer goes nowhere.
    let id = c.id();
    c.send(&ToEngine::Answer { id, re: "p1".into(), answer: Answer::Yes });
    assert_eq!(code(c.recv()), "no_prompt");

    // Nothing that needs the policy password works before it exists, and the socket can't set
    // the first one (BUG-12 of the first pentest).
    for op in [
        Admin::PasswordSet,
        Admin::PipelineAllow,
        Admin::Watchdog { on: false },
        Admin::BatchMode { mode: "B".into() },
        Admin::PayerAdd { name: "x".into(), keystore: json!({}) },
    ] {
        assert_eq!(code(c.admin(op.clone())), "no_password", "{op:?}");
    }

    // requested_at: stale and future are refused before anything runs.
    let r = |t: u64| json!({"intent": "pay", "requested_at": t, "payer": "savings", "payees": ["vinay"], "amounts": ["0.01"]});
    assert_eq!(code(c.submit(r(now() - 601))), "stale");
    assert_eq!(code(c.submit(r(now() + 61))), "stale");
    assert_eq!(code(c.submit(r(0))), "stale");
    assert_eq!(code(c.submit(json!({"intent": "pay", "requested_at": u64::MAX, "payer": "savings", "payees": ["vinay"], "amounts": ["0.01"]}))), "stale");
    // A fresh pay from a wallet that doesn't exist.
    assert_eq!(code(c.submit(r(now()))), "unknown_payer");

    // Attachments only on a pay; never on config or reads.
    let id = c.id();
    c.send(&ToEngine::Submit {
        id,
        request: json!({"intent": "insight", "requested_at": now(), "sql": "SELECT 1"}),
        attachments: vec![engine_proto::Attachment { filename: "a.pdf".into(), content: vec![1] }],
    });
    assert_eq!(code(c.recv()), "bad_request");

    // Sequences: 1 to 8 steps.
    let step = Step { request: json!({"intent": "rate", "requested_at": now(), "base": "ETH", "quote": "USDC"}), attachments: vec![] };
    for n in [0usize, 9] {
        let id = c.id();
        c.send(&ToEngine::Sequence { id, steps: vec![step.clone(); n] });
        assert_eq!(code(c.recv()), "bad_request", "{n} steps");
    }

    // Reads are refused until the user allows them.
    for q in [Query::Caps, Query::Directory, Query::Sql { sql: "SELECT 1".into() }, Query::Context, Query::Pending] {
        assert_eq!(code(c.query(q.clone())), "refused", "{q:?}");
    }
    assert_eq!(code(c.submit(json!({"intent": "insight", "sql": "SELECT 1"}))), "refused");

    // SQL sandbox, once reads are on.
    allow_reads_directly(&home);
    let sql = |c: &mut Client, s: &str| code(c.query(Query::Sql { sql: s.into() }));
    assert_eq!(sql(&mut c, "SELECT count(*) FROM transactions"), "ok");
    for bad in [
        "DELETE FROM transactions",
        "UPDATE transactions SET status = 'sent'",
        "INSERT INTO tags (tag_id) VALUES ('x')",
        "DROP TABLE transactions",
        "SELECT * FROM attachments",
        "SELECT * FROM meta",
        "SELECT sql FROM sqlite_master",
        "SELECT * FROM pragma_table_info('transactions')",
        "PRAGMA writable_schema = 1",
        "ATTACH DATABASE '/tmp/x.db' AS x",
        "SELECT load_extension('/tmp/x.so')",
        "SELECT readfile('/etc/passwd')",
        "SELECT 1; DELETE FROM transactions",
        "WITH RECURSIVE r(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM r) SELECT count(*) FROM r",
        "SELECT printf('%.*c', 100000000, 'x')",
        "SELECT hex(randomblob(100000000))",
        "VACUUM INTO '/tmp/pe-copy.db'",
    ] {
        assert_ne!(sql(&mut c, bad), "ok", "{bad}");
    }
    assert!(!std::path::Path::new("/tmp/pe-copy.db").exists());

    // Connection limit: the 33rd is closed at accept, the daemon keeps serving.
    let extra: Vec<_> = (0..40).map(|_| std::os::unix::net::UnixStream::connect(&socket)).collect();
    drop(extra);
    std::thread::sleep(std::time::Duration::from_millis(300));
    let mut fresh = Client::connect(&socket);
    assert!(matches!(fresh.hello(), FromEngine::Ready { .. }));
}
