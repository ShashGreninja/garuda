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

// regression: D251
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
assert hello["config"]["safety"] == "hard"
assert hello["config"]["proxy"] == "socks5h://127.0.0.1:19050"
planner = hello["config"]["pllm"]["primary"]
assert planner["backend"] == "remote" and planner["endpoint"] == "openrouter"
assert hello["config"]["qllm"]["primary"] == {"backend": "local", "model": "qwen2.5:7b-instruct"}
assert hello["config"]["pllm"]["fallback"]["model"] == "backup"
send(type="hello", version=1, re=hello["id"], documents=True, web=False)
turn = recv()
if turn["segments"] == [{"kind": "typed", "text": "slow"}]:
    send(type="query", id="slow1", query={"what": "context"})
    sys.stdin.readline()
    send(type="reply", re=turn["id"], reply={"intent": "status", "sections": ["wallets"]})
    sys.exit()
assert turn["type"] == "turn" and turn["segments"] == [{"kind": "typed", "text": "show "}, {"kind":"paste","text":"wallets"}]
send(type="ui",kind="fallback",id="fall1",role="pllm",failed=planner,error="timeout",fallback={"backend":"local","model":"backup"})
assert recv() == {"type":"answer","re":"fall1","value":"once"}
send(type="ui", kind="choose", id="pick1", question="Which record?", options=["Alice", "Bob"])
answer = recv()
assert answer == {"type": "answer", "re": "pick1", "value": 1}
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
        .env("OPENROUTER_API_KEY", "test-key")
        .env("WALLET_SOCKET", &socket)
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_STATE_HOME", &root)
        .env("WALLET_TOR_SOCKS", "127.0.0.1:19050")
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
    writeln!(
        engine,
        r#"{{"type":"ready","network":"anvil","tor":false}}"#
    )
    .unwrap();
    assert_eq!(receive_native(&mut browser_in)["type"], "ready");
    for what in ["recent", "responses"] {
        send_native(
            &mut browser,
            json!({"type":"query","id":"inspect","query":{"what":what,"limit":9999,"results":true}}),
        );
        let query = read_json(&mut engine_in);
        assert_eq!(query["query"]["limit"], 20);
        assert_eq!(
            query["query"]["results"],
            if what == "recent" {
                json!(false)
            } else {
                Value::Null
            }
        );
        writeln!(engine, "{}", json!({"type":"done","re":"inspect","ok":false,"code":"refused","message":"reads disabled"})).unwrap();
        assert_eq!(receive_native(&mut browser_in)["code"], "refused");
    }
    for (id, text) in [("routing", "still starting"), ("slow", "slow")] {
        send_native(
            &mut browser,
            json!({"type":"user_text","id":id,"text":text,"wallet":"savings","safety":"hard","fallback_model":"backup"}),
        );
        let route = read_json(&mut engine_in);
        assert_eq!(
            receive_native(&mut browser_in),
            json!({"type":"turn_state","re":id,"cancellable":true})
        );
        let ready = json!({"type":"ready","re":route["id"],"network":"anvil","tor":true});
        let query = if id == "slow" {
            writeln!(engine, "{ready}").unwrap();
            Some(read_json(&mut engine_in))
        } else {
            None
        };
        send_native(
            &mut browser,
            json!({"type":"cancel_turn","id":"esc","re":id}),
        );
        assert_eq!(
            receive_native(&mut browser_in),
            json!({"type":"idle","re":id,"cancelled":true})
        );
        if let Some(query) = query {
            writeln!(
                engine,
                "{}",
                json!({"type":"done","re":query["id"],"ok":true,"data":{}})
            )
            .unwrap();
        } else {
            writeln!(engine, "{ready}").unwrap();
        }
    }
    send_native(
        &mut browser,
        json!({
            "type":"user_text","id":"browser2","text":"show wallets","wallet":"savings","safety":"hard","fallback_model":"backup",
            "segments":[{"kind":"typed","text":"show "},{"kind":"paste","text":"wallets"}]
        }),
    );
    let route = read_json(&mut engine_in);
    assert_eq!(route["type"], "hello");
    assert_eq!(
        receive_native(&mut browser_in),
        json!({"type":"turn_state","re":"browser2","cancellable":true})
    );
    writeln!(
        engine,
        "{}",
        json!({"type":"ready","re":route["id"],"network":"anvil","tor":true})
    )
    .unwrap();
    let fallback = receive_native(&mut browser_in);
    assert_eq!(fallback["prompt"]["kind"], "pipeline_fallback");
    send_native(
        &mut browser,
        json!({"type":"answer","id":"ans0","re":fallback["id"],"answer":{"kind":"fallback","value":"once"}}),
    );
    assert_eq!(receive_native(&mut browser_in)["code"], "pipeline_fallback");
    let prompt = receive_native(&mut browser_in);
    assert_eq!(prompt["prompt"]["kind"], "pipeline_choice");
    assert_eq!(prompt["prompt"]["options"], json!(["Alice", "Bob"]));
    send_native(
        &mut browser,
        json!({"type":"answer", "id":"answer1", "re":prompt["id"], "answer":{"kind":"choice", "index":1}}),
    );
    let acknowledgement = receive_native(&mut browser_in);
    assert_eq!(
        acknowledgement["code"], "pipeline_choice",
        "{acknowledgement}"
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
    assert_eq!(submit["request"]["meta"], json!({"100":"fixture"}));
    assert_eq!(submit["request"]["requested_at"], 7);
    assert_eq!(
        receive_native(&mut browser_in),
        json!({"type":"turn_state","re":"browser2","cancellable":false})
    );
    assert_eq!(receive_native(&mut browser_in)["type"], "submitted");
    send_native(
        &mut browser,
        json!({"type":"cancel_turn","id":"late","re":"browser2"}),
    );
    assert_eq!(
        receive_native(&mut browser_in),
        json!({"type":"turn_cancel_rejected","re":"browser2"})
    );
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

#[test]
fn zkapi_turn_without_a_profile_fails_without_starting_the_pipeline() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("extension-zkapi-unavailable-{nonce}"));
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
    std::fs::write(
        &python,
        format!("#!/bin/sh\ntouch '{}'\n", root.join("started").display()),
    )
    .unwrap();
    std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o700)).unwrap();
    let socket = root.join("engine.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut host = Command::new(env!("CARGO_BIN_EXE_wallet-host"))
        .env("EF_PIPELINE_DIR", &root)
        .env("WALLET_SOCKET", &socket)
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_STATE_HOME", &root)
        .env("ZKAPI_CLIENTD_CONFIG_DIR", root.join("missing-profile"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut engine, _) = listener.accept().unwrap();
    let mut engine_in = BufReader::new(engine.try_clone().unwrap());
    let mut browser = host.stdin.take().unwrap();
    let mut output = host.stdout.take().unwrap();
    send_native(&mut browser, json!({"type":"hello","id":"b1"}));
    assert_eq!(read_json(&mut engine_in)["type"], "hello");
    writeln!(engine, r#"{{"type":"ready","network":"anvil"}}"#).unwrap();
    assert_eq!(receive_native(&mut output)["type"], "ready");
    send_native(
        &mut browser,
        json!({"type":"zk_turn","id":"b2","text":"hello"}),
    );
    assert_eq!(
        receive_native(&mut output),
        json!({"type":"turn_state","re":"b2","cancellable":true})
    );
    let error = receive_native(&mut output);
    assert_eq!(error["type"], "assistant");
    assert_eq!(error["error"], true);
    assert!(
        error["text"]
            .as_str()
            .unwrap()
            .contains("zkAPI unavailable")
    );
    assert_eq!(receive_native(&mut output)["type"], "idle");
    assert!(!root.join("started").exists());
    drop(browser);
    assert!(host.wait().unwrap().success());
}

// regression: D167
#[test]
fn recovery_menu_requires_engine_authorization_and_obeys_refusal() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("extension-zkapi-recovery-{nonce}"));
    std::fs::create_dir(&root).unwrap();
    let socket = root.join("engine.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut host = Command::new(env!("CARGO_BIN_EXE_wallet-host"))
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
    let mut output = host.stdout.take().unwrap();
    send_native(&mut browser, json!({"type":"hello","id":"b1"}));
    assert_eq!(read_json(&mut engine_in)["type"], "hello");
    writeln!(engine, "{}", json!({"type":"ready","network":"anvil"})).unwrap();
    assert_eq!(receive_native(&mut output)["type"], "ready");
    send_native(&mut browser, json!({"type":"zk_manage","id":"b2"}));
    let auth = read_json(&mut engine_in);
    assert_eq!(auth["type"], "authorize");
    assert!(auth["reason"].as_str().unwrap().contains("recovery"));
    assert_eq!(receive_native(&mut output)["type"], "submitted");
    writeln!(
        engine,
        "{}",
        json!({"type":"done","re":auth["id"],"ok":false,"code":"declined"})
    )
    .unwrap();
    let done = receive_native(&mut output);
    assert_eq!(done["ok"], false);
    assert_eq!(done["message"], "Setup declined.");
    drop(browser);
    assert!(host.wait().unwrap().success());
    std::fs::remove_dir_all(root).unwrap();
}
