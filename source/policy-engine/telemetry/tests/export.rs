//! tier: integration
//! blocks: OBS
//! Telemetry turned on against a fake collector on loopback: spans, a relayed pipeline line
//! and metrics arrive as OTLP JSON, parented across the `traceparent`, with nothing that isn't
//! on the allow-list.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;

/// Accepts POSTs and hands each (path, body) over.
fn collector() -> (u16, mpsc::Receiver<(String, Value)>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let mut got = Vec::new();
            let mut buf = [0u8; 8192];
            let (path, body) = loop {
                let n = s.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break (String::new(), Vec::new());
                }
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .and_then(|n| n.trim().parse().ok())
                        .unwrap_or(0);
                    if body.len() >= len {
                        let path = head
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or_default()
                            .to_string();
                        break (path, body.as_bytes().to_vec());
                    }
                }
            };
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
            if let Ok(v) = serde_json::from_slice(&body) {
                let _ = tx.send((path, v));
            }
        }
    });
    (port, rx)
}

fn spans_of(bodies: &[(String, Value)]) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for (path, v) in bodies {
        if path != "/v1/traces" {
            continue;
        }
        for rs in v["resourceSpans"].as_array().unwrap() {
            let service = rs["resource"]["attributes"][0]["value"]["stringValue"]
                .as_str()
                .unwrap()
                .to_string();
            for s in rs["scopeSpans"][0]["spans"].as_array().unwrap() {
                out.push((service.clone(), s.clone()));
            }
        }
    }
    out
}

#[test]
fn spans_relayed_lines_and_metrics_reach_the_collector() {
    let (port, rx) = collector();
    assert!(telemetry::init_with(
        "wallet",
        &format!("http://127.0.0.1:{port}")
    ));

    let (trace, turn_id) = {
        let mut turn = telemetry::Span::root("wallet.turn");
        turn.set("turn.source", "typed")
            .set("not.listed", "dropped")
            .set("intent", "0x52908400098527886E0F7030069857D2E4169EE7");
        let ctx = turn.ctx().unwrap();
        {
            let _in = turn.enter();
            let mut child = telemetry::Span::start("engine.prompt");
            child.code("refused");
        }
        // What the pipeline prints for its part of this turn.
        let tp = turn.traceparent().unwrap();
        let parts: Vec<&str> = tp.split('-').collect();
        let now = telemetry::now_ns();
        telemetry::relay(&format!(
            r#"OT {{"k":"span","name":"pipeline.plan","trace":"{}","span":"0a0b0c0d0e0f0102","parent":"{}","start":{},"end":{},"attrs":{{"model.role":"pllm","prompt":"pay rahul"}},"error":false}}"#,
            parts[1],
            parts[2],
            now - 1000,
            now
        ));
        telemetry::relay(
            r#"OT {"k":"count","name":"ef_pipeline_gate_total","labels":{"outcome":"E_UNGROUNDED"},"value":1}"#,
        );
        telemetry::relay("OT {\"k\":\"span\",\"name\":\"engine.unlock\"}");
        (ctx.trace, ctx.span)
    };
    telemetry::count(
        "ef_wallet_turns_total",
        &[("source", "typed"), ("outcome", "ok")],
    );
    telemetry::observe("ef_wallet_turn_seconds", &[("source", "typed")], 1.5);
    telemetry::flush(Duration::from_secs(10));

    let mut bodies = Vec::new();
    while let Ok(b) = rx.recv_timeout(Duration::from_secs(5)) {
        bodies.push(b);
        let have_metrics = bodies.iter().any(|(p, _)| p == "/v1/metrics");
        if have_metrics && spans_of(&bodies).len() >= 3 {
            break;
        }
    }
    let spans = spans_of(&bodies);
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let find = |name: &str| {
        spans
            .iter()
            .find(|(_, s)| s["name"] == name)
            .unwrap()
            .clone()
    };

    let (svc, turn) = find("wallet.turn");
    assert_eq!(svc, "wallet");
    assert_eq!(turn["traceId"], hex(&trace));
    let keys: Vec<&str> = (turn["attributes"].as_array().unwrap().iter())
        .map(|a| a["key"].as_str().unwrap())
        .collect();
    assert!(!keys.contains(&"not.listed"));
    let intent = (turn["attributes"].as_array().unwrap().iter())
        .find(|a| a["key"] == "intent")
        .unwrap();
    assert_eq!(intent["value"]["stringValue"], "redacted");

    let (_, child) = find("engine.prompt");
    assert_eq!(child["parentSpanId"], hex(&turn_id));
    assert_eq!(child["status"]["code"], 2);

    let (svc, plan) = find("pipeline.plan");
    assert_eq!(svc, "pipeline");
    assert_eq!(plan["traceId"], hex(&trace));
    assert_eq!(plan["parentSpanId"], hex(&turn_id));
    assert!(!plan.to_string().contains("pay rahul"));
    assert!(spans.iter().all(|(_, s)| s["name"] != "engine.unlock"));

    let metrics: Vec<String> = (bodies.iter())
        .filter(|(p, _)| p == "/v1/metrics")
        .flat_map(|(_, v)| {
            (v["resourceMetrics"].as_array().unwrap().iter())
                .flat_map(|r| r["scopeMetrics"][0]["metrics"].as_array().unwrap().clone())
                .map(|m| m["name"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        })
        .collect();
    for m in [
        "ef_wallet_turns_total",
        "ef_wallet_turn_seconds",
        "ef_pipeline_gate_total",
        "ef_telemetry_relay_rejected_total",
    ] {
        assert!(
            metrics.iter().any(|n| n == m),
            "{m} missing from {metrics:?}"
        );
    }
}
