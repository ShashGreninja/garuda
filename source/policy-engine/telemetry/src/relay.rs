//! The pipeline's telemetry, relayed. The pipeline runs in a Landlock sandbox that can reach
//! only port 443 and the local model, so it can't send to the collector itself; it prints
//! `OT <json>` lines on stderr instead (`pipeline/core/telemetry.py`), and the front end that
//! reads that stderr (the wallet or `wallet-host`) hands each line here. The pipeline is
//! treated like any untrusted sender: every line is checked against the same allow-list and
//! value rule before it is queued, and a bad line is dropped and counted.
//!
//! ```text
//! OT {"k":"span","name":"pipeline.plan","trace":"<32 hex>","span":"<16 hex>","parent":"<16 hex>"|null,
//!     "start":<unix ns>,"end":<unix ns>,"attrs":{"model.role":"pllm"},"error":false}
//! OT {"k":"count","name":"ef_pipeline_gate_total","labels":{"outcome":"ok"},"value":1}
//! OT {"k":"observe","name":"ef_pipeline_model_seconds","labels":{"role":"pllm"},"value":1.25}
//! ```

use serde_json::Value;

use crate::metrics::Update;
use crate::otlp::{SpanRecord, Val};
use crate::{PIPELINE, allow, count, enqueue, now_ns, state, unhex};

/// Longest `OT` line taken, prefix included.
pub const MAX_LINE: usize = 16 * 1024;
const MAX_ATTRS: usize = 32;
const DAY_NS: u64 = 86_400 * 1_000_000_000;

/// Relays one `OT ` line from the pipeline. Does nothing while telemetry is off.
pub fn relay(line: &str) {
    if state().is_none() {
        return;
    }
    if let Err(reason) = take(line) {
        count("ef_telemetry_relay_rejected_total", &[("reason", reason)]);
    }
}

fn take(line: &str) -> Result<(), &'static str> {
    if line.len() > MAX_LINE {
        return Err("too_long");
    }
    let body = line.trim_end().strip_prefix("OT ").ok_or("no_prefix")?;
    let v: Value = serde_json::from_str(body).map_err(|_| "not_json")?;
    match v["k"].as_str() {
        Some("span") => queue(span(&v, now_ns())?),
        Some(k @ ("count" | "observe")) => metric(k, &v),
        _ => Err("bad_kind"),
    }
}

fn queue(rec: SpanRecord) -> Result<(), &'static str> {
    enqueue(rec);
    Ok(())
}

/// A relayed span, checked. `now` bounds its times.
pub(crate) fn span(v: &Value, now: u64) -> Result<SpanRecord, &'static str> {
    let name = v["name"].as_str().ok_or("bad_name")?;
    let pipeline_side = name.starts_with("pipeline.") || name.starts_with("interpreter.");
    if !allow::allow().spans.contains(name) || !pipeline_side {
        return Err("bad_name");
    }
    let trace = v["trace"].as_str().and_then(unhex::<16>).ok_or("bad_id")?;
    let span = v["span"].as_str().and_then(unhex::<8>).ok_or("bad_id")?;
    let parent = match &v["parent"] {
        Value::Null => None,
        p => Some(p.as_str().and_then(unhex::<8>).ok_or("bad_id")?),
    };
    let (start, end) = (
        v["start"].as_u64().ok_or("bad_time")?,
        v["end"].as_u64().ok_or("bad_time")?,
    );
    if end < start || end - start > DAY_NS || end.abs_diff(now) > DAY_NS {
        return Err("bad_time");
    }
    let mut attrs = Vec::new();
    if let Some(map) = v["attrs"].as_object() {
        for (k, val) in map.iter().take(MAX_ATTRS) {
            if !allow::allow().attributes.contains(k.as_str()) {
                continue;
            }
            let val = match val {
                Value::String(s) => Val::Str(allow::clean(s)),
                Value::Bool(b) => Val::Bool(*b),
                Value::Number(n) if n.is_i64() => Val::Int(n.as_i64().unwrap_or_default()),
                Value::Number(n) => match n.as_f64() {
                    Some(f) if f.is_finite() => Val::F64(f),
                    _ => continue,
                },
                _ => continue,
            };
            attrs.push((k.clone(), val));
        }
    }
    Ok(SpanRecord {
        service: PIPELINE,
        name: name.to_string(),
        trace,
        span,
        parent,
        start_ns: start,
        end_ns: end,
        attrs,
        error: v["error"].as_bool().unwrap_or(false),
    })
}

fn metric(kind: &str, v: &Value) -> Result<(), &'static str> {
    let name = v["name"].as_str().ok_or("bad_metric")?;
    if !name.starts_with("ef_pipeline_") {
        return Err("bad_metric");
    }
    let labels: Vec<(String, String)> = (v["labels"].as_object().into_iter().flatten())
        .take(8)
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
        .collect();
    let labels: Vec<(&str, &str)> = labels
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let update = match kind {
        "count" => match v["value"].as_u64() {
            Some(n @ 1..=1_000_000) => Update::Add(n),
            _ => return Err("bad_value"),
        },
        _ => match v["value"].as_f64() {
            Some(f) if f.is_finite() && (0.0..=86_400.0).contains(&f) => Update::Observe(f),
            _ => return Err("bad_value"),
        },
    };
    let s = state().ok_or("off")?;
    if s.registry.record(PIPELINE, name, &labels, update) {
        Ok(())
    } else {
        Err("bad_metric")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: u64 = 1_800_000_000_000_000_000;

    fn good() -> Value {
        json!({"k": "span", "name": "pipeline.plan", "trace": "4b".repeat(16), "span": "01".repeat(8),
               "parent": "02".repeat(8), "start": NOW - 5, "end": NOW, "error": true,
               "attrs": {"model.role": "pllm", "gate.confirmations": 2, "prompt": "pay rahul",
                         "model.name": "0x52908400098527886E0F7030069857D2E4169EE7"}})
    }

    #[test]
    fn a_good_span_is_taken_with_only_listed_attributes_and_clean_values() {
        let r = span(&good(), NOW).unwrap();
        assert_eq!(r.service, PIPELINE);
        assert_eq!(r.parent, Some([2; 8]));
        assert!(r.error);
        let keys: Vec<&str> = r.attrs.iter().map(|(k, _)| k.as_str()).collect();
        assert!(!keys.contains(&"prompt"));
        let name = r.attrs.iter().find(|(k, _)| k == "model.name").unwrap();
        assert_eq!(name.1, Val::Str(allow::REDACTED.into()));
        assert!(
            r.attrs
                .contains(&("gate.confirmations".into(), Val::Int(2)))
        );
    }

    #[test]
    fn unlisted_or_foreign_names_bad_ids_and_bad_times_are_refused() {
        let with = |k: &str, v: Value| {
            let mut g = good();
            g[k] = v;
            span(&g, NOW).map(|_| ())
        };
        assert_eq!(with("name", json!("pipeline.secret")), Err("bad_name"));
        assert_eq!(with("name", json!("engine.sign")), Err("bad_name"));
        assert_eq!(with("name", json!("engine.message")), Err("bad_name"));
        assert_eq!(with("trace", json!("0".repeat(32))), Err("bad_id"));
        assert_eq!(with("span", json!("XY".repeat(8))), Err("bad_id"));
        assert_eq!(with("parent", json!(7)), Err("bad_id"));
        assert_eq!(with("start", json!(NOW + 1)), Err("bad_time"));
        assert_eq!(with("end", json!(NOW + 2 * DAY_NS)), Err("bad_time"));
        assert_eq!(with("parent", Value::Null), Ok(()));
    }

    #[test]
    fn lines_without_the_prefix_or_too_long_are_refused() {
        assert_eq!(take("FT {}"), Err("no_prefix"));
        assert_eq!(
            take(&format!("OT {}", " ".repeat(MAX_LINE))),
            Err("too_long")
        );
        assert_eq!(take("OT not json"), Err("not_json"));
        assert_eq!(take("OT {\"k\":\"log\"}"), Err("bad_kind"));
    }
}
