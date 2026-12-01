//! tier: integration
//! blocks: FE-BRIDGE
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

fn read_json(reader: &mut impl BufRead) -> Value {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

fn send_native(writer: &mut impl Write, value: Value) {
    let bytes = serde_json::to_vec(&value).unwrap();
    writer
        .write_all(&(bytes.len() as u32).to_le_bytes())
        .unwrap();
    writer.write_all(&bytes).unwrap();
}

fn receive_native(reader: &mut impl Read) -> Value {
    let mut size = [0; 4];
    reader.read_exact(&mut size).unwrap();
    let mut bytes = vec![0; u32::from_le_bytes(size) as usize];
    reader.read_exact(&mut bytes).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

// regression: D169
#[test]
fn browser_turn_reaches_camel_and_submits_its_released_request() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("extension-camel-test-{nonce}"));
    std::fs::create_dir(&root).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let python = root.join(".venv/bin/python");
    std::fs::create_dir_all(python.parent().unwrap()).unwrap();
    std::fs::write(&python, r#"#!/usr/bin/python3
import json, sys
def recv():
    return json.loads(sys.stdin.readline())
def send(**msg):
    print(json.dumps(msg), flush=True)
hello = recv()
assert hello["type"] == "hello" and hello["ready"]["network"] == "anvil"
assert hello["config"]["default_payer"] == "savings"
send(type="hello", version=1, re=hello["id"], documents=True, web=False)
turn = recv()
assert turn["type"] == "turn" and turn["segments"] == [{"kind": "typed", "text": "show wallets"}]
send(type="query", id="p1", query={"what": "context"})
done = recv()
assert done["type"] == "done" and done["re"] == "p1" and done["ok"]
send(type="reply", re=turn["id"], reply={"intent": "status", "sections": ["wallets"], "requested_at": 7, "meta": {"100": "fixture"}})
while sys.stdin.readline():
    pass
"#).unwrap();
    std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o700)).unwrap();

    let socket = root.join("engine.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut host = Command::new(env!("CARGO_BIN_EXE_wallet-host"))
        .env("EF_PIPELINE_DIR", &root)
        .env("WALLET_SOCKET", &socket)
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_STATE_HOME", &root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut engine, _) = listener.accept().unwrap();
    engine
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut engine_in = BufReader::new(engine.try_clone().unwrap());
    let mut browser = host.stdin.take().unwrap();
    let mut browser_in = host.stdout.take().unwrap();
    send_native(&mut browser, json!({"type":"hello","id":"browser1"}));
    assert_eq!(read_json(&mut engine_in)["type"], "hello");
    writeln!(engine, r#"{{"type":"ready","network":"anvil"}}"#).unwrap();
    assert_eq!(receive_native(&mut browser_in)["type"], "ready");
    send_native(
        &mut browser,
        json!({
            "type":"user_text","id":"browser2","text":"show wallets","wallet":"savings"
        }),
    );
    let query = read_json(&mut engine_in);
    assert_eq!(query["query"], json!({"what":"context"}));
    writeln!(
        engine,
        "{}",
        json!({
            "type":"done","re":query["id"],"ok":true,"code":"ok","message":"","data":{}
        })
    )
    .unwrap();
    let submit = read_json(&mut engine_in);
    assert_eq!(submit["type"], "submit");
    // The host's clock and channel replace the child's (pentest B-L13-1, security audit M6);
    // the pipeline's other meta stays.
    assert_eq!(
        submit["request"]["meta"],
        json!({"100":"fixture","102":"extension","105":"show wallets"})
    );
    let at = submit["request"]["requested_at"].as_u64().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(at != 7 && now.abs_diff(at) < 300, "{at}");
    assert_eq!(receive_native(&mut browser_in)["type"], "submitted");
    writeln!(
        engine,
        "{}",
        json!({
            "type":"done","re":submit["id"],"ok":true,"code":"ok","message":"","data":{}
        })
    )
    .unwrap();
    assert_eq!(receive_native(&mut browser_in)["type"], "done");
    assert_eq!(
        receive_native(&mut browser_in),
        json!({"type":"idle","re":"browser2"})
    );
    drop(browser);
    assert!(host.wait().unwrap().success());
}
