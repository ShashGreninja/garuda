//! OTLP/HTTP JSON bodies (`/v1/traces`, `/v1/metrics`), written by hand from the spec's JSON
//! mapping: ids in lower-case hex, 64-bit integers as strings, enums as numbers.

use std::collections::BTreeMap;

use serde_json::{Value as Json, json};

use crate::metrics::{BOUNDS, Key, Value};

const SCOPE: &str = "ef-telemetry";

/// An attribute value. Text has passed the value rule before it gets here.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Str(String),
    Int(i64),
    Bool(bool),
    F64(f64),
}

impl From<&str> for Val {
    fn from(s: &str) -> Val {
        Val::Str(s.to_string())
    }
}
impl From<String> for Val {
    fn from(s: String) -> Val {
        Val::Str(s)
    }
}
impl From<bool> for Val {
    fn from(b: bool) -> Val {
        Val::Bool(b)
    }
}
impl From<i64> for Val {
    fn from(n: i64) -> Val {
        Val::Int(n)
    }
}
impl From<u64> for Val {
    fn from(n: u64) -> Val {
        Val::Int(i64::try_from(n).unwrap_or(i64::MAX))
    }
}
impl From<usize> for Val {
    fn from(n: usize) -> Val {
        Val::Int(i64::try_from(n).unwrap_or(i64::MAX))
    }
}
impl From<u32> for Val {
    fn from(n: u32) -> Val {
        Val::Int(n.into())
    }
}
impl From<f64> for Val {
    fn from(n: f64) -> Val {
        Val::F64(n)
    }
}

/// A finished span, ready to send.
#[derive(Debug, Clone, PartialEq)]
pub struct SpanRecord {
    /// `service.name` of the process that made it (`pipeline` for relayed spans).
    pub service: &'static str,
    pub name: String,
    pub trace: [u8; 16],
    pub span: [u8; 8],
    pub parent: Option<[u8; 8]>,
    pub start_ns: u64,
    pub end_ns: u64,
    pub attrs: Vec<(String, Val)>,
    pub error: bool,
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn value(v: &Val) -> Json {
    match v {
        Val::Str(s) => json!({ "stringValue": s }),
        Val::Int(n) => json!({ "intValue": n.to_string() }),
        Val::Bool(b) => json!({ "boolValue": b }),
        Val::F64(f) if f.is_finite() => json!({ "doubleValue": f }),
        Val::F64(_) => json!({ "stringValue": "nan" }),
    }
}

fn attrs<'a>(list: impl IntoIterator<Item = (&'a str, &'a Val)>) -> Json {
    Json::Array(
        list.into_iter()
            .map(|(k, v)| json!({ "key": k, "value": value(v) }))
            .collect(),
    )
}

fn resource(service: &str) -> Json {
    json!({ "attributes": attrs([("service.name", &Val::Str(service.to_string()))]) })
}

/// The `/v1/traces` body: one resource per service, in a stable order.
pub fn traces(spans: &[SpanRecord]) -> Json {
    let mut by: BTreeMap<&str, Vec<Json>> = BTreeMap::new();
    for s in spans {
        let mut j = json!({
            "traceId": hex(&s.trace),
            "spanId": hex(&s.span),
            "name": s.name,
            "kind": 1,
            "startTimeUnixNano": s.start_ns.to_string(),
            "endTimeUnixNano": s.end_ns.to_string(),
            "attributes": attrs(s.attrs.iter().map(|(k, v)| (k.as_str(), v))),
            "status": { "code": if s.error { 2 } else { 1 } },
        });
        if let Some(p) = s.parent {
            j["parentSpanId"] = json!(hex(&p));
        }
        by.entry(s.service).or_default().push(j);
    }
    let resources: Vec<Json> = by
        .into_iter()
        .map(|(service, spans)| {
            json!({
                "resource": resource(service),
                "scopeSpans": [{ "scope": { "name": SCOPE }, "spans": spans }],
            })
        })
        .collect();
    json!({ "resourceSpans": resources })
}

/// One service's points, by metric name.
type ByName<'a> = BTreeMap<&'a str, Vec<(&'a Key, &'a Value)>>;

/// The `/v1/metrics` body for a snapshot; `start_ns` is when the process started counting.
pub fn metrics(snapshot: &[(Key, Value)], start_ns: u64, now_ns: u64) -> Json {
    let mut by: BTreeMap<&str, ByName<'_>> = BTreeMap::new();
    for (k, v) in snapshot {
        by.entry(k.service)
            .or_default()
            .entry(k.name.as_str())
            .or_default()
            .push((k, v));
    }
    let (start, now) = (start_ns.to_string(), now_ns.to_string());
    let resources: Vec<Json> = by
        .into_iter()
        .map(|(service, names)| {
            let metrics: Vec<Json> = names
                .into_iter()
                .map(|(name, points)| {
                    let point = |k: &Key| {
                        let labels: Vec<(String, Val)> = (k.labels.iter())
                            .map(|(l, v)| (l.clone(), Val::Str(v.clone())))
                            .collect();
                        json!({
                            "attributes": attrs(labels.iter().map(|(k, v)| (k.as_str(), v))),
                            "startTimeUnixNano": start,
                            "timeUnixNano": now,
                        })
                    };
                    match points[0].1 {
                        Value::Counter(_) => {
                            let dps: Vec<Json> = (points.iter())
                                .map(|(k, v)| {
                                    let mut p = point(k);
                                    if let Value::Counter(n) = v {
                                        p["asInt"] = json!(n.to_string());
                                    }
                                    p
                                })
                                .collect();
                            json!({ "name": name, "sum": {
                                "dataPoints": dps, "aggregationTemporality": 2, "isMonotonic": true } })
                        }
                        Value::Gauge(_) => {
                            let dps: Vec<Json> = (points.iter())
                                .map(|(k, v)| {
                                    let mut p = point(k);
                                    if let Value::Gauge(n) = v {
                                        p["asInt"] = json!(n.to_string());
                                    }
                                    p
                                })
                                .collect();
                            json!({ "name": name, "gauge": { "dataPoints": dps } })
                        }
                        Value::Histogram { .. } => {
                            let dps: Vec<Json> = (points.iter())
                                .map(|(k, v)| {
                                    let mut p = point(k);
                                    if let Value::Histogram { count, sum, buckets } = v {
                                        p["count"] = json!(count.to_string());
                                        p["sum"] = json!(sum);
                                        p["bucketCounts"] =
                                            json!(buckets.iter().map(u64::to_string).collect::<Vec<_>>());
                                        p["explicitBounds"] = json!(BOUNDS);
                                    }
                                    p
                                })
                                .collect();
                            json!({ "name": name, "unit": "s", "histogram": {
                                "dataPoints": dps, "aggregationTemporality": 2 } })
                        }
                    }
                })
                .collect();
            json!({
                "resource": resource(service),
                "scopeMetrics": [{ "scope": { "name": SCOPE }, "metrics": metrics }],
            })
        })
        .collect();
    json!({ "resourceMetrics": resources })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{Registry, Update};

    #[test]
    fn a_span_is_encoded_with_hex_ids_string_times_and_a_status() {
        let s = SpanRecord {
            service: "policy-engine",
            name: "engine.message".into(),
            trace: [0xab; 16],
            span: [0x01; 8],
            parent: Some([0x02; 8]),
            start_ns: 1,
            end_ns: 2,
            attrs: vec![
                ("intent".into(), Val::from("pay")),
                ("requests".into(), Val::from(3u64)),
            ],
            error: true,
        };
        let j = traces(&[s]);
        let rs = &j["resourceSpans"][0];
        assert_eq!(
            rs["resource"]["attributes"][0]["value"]["stringValue"],
            "policy-engine"
        );
        let span = &rs["scopeSpans"][0]["spans"][0];
        assert_eq!(span["traceId"], "ab".repeat(16));
        assert_eq!(span["spanId"], "01".repeat(8));
        assert_eq!(span["parentSpanId"], "02".repeat(8));
        assert_eq!(span["startTimeUnixNano"], "1");
        assert_eq!(span["status"]["code"], 2);
        assert_eq!(span["attributes"][1]["value"]["intValue"], "3");
    }

    #[test]
    fn spans_of_two_services_go_under_two_resources() {
        let mk = |service| SpanRecord {
            service,
            name: "x".into(),
            trace: [1; 16],
            span: [1; 8],
            parent: None,
            start_ns: 0,
            end_ns: 0,
            attrs: vec![],
            error: false,
        };
        let j = traces(&[mk("wallet"), mk("pipeline"), mk("wallet")]);
        assert_eq!(j["resourceSpans"].as_array().unwrap().len(), 2);
        assert!(
            j["resourceSpans"][0]["scopeSpans"][0]["spans"][0]
                .get("parentSpanId")
                .is_none()
        );
    }

    #[test]
    fn metrics_are_cumulative_with_one_more_bucket_count_than_bounds() {
        let r = Registry::default();
        r.record(
            "e",
            "ef_engine_requests_total",
            &[("intent", "pay"), ("code", "ok")],
            Update::Add(2),
        );
        r.record(
            "e",
            "ef_engine_rpc_seconds",
            &[("cmd", "balance")],
            Update::Observe(0.2),
        );
        r.record("e", "ef_engine_connections", &[], Update::Set(3));
        let j = metrics(&r.snapshot(), 10, 20);
        let ms = j["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
            .as_array()
            .unwrap();
        let by = |n: &str| ms.iter().find(|m| m["name"] == n).unwrap().clone();
        let c = by("ef_engine_requests_total");
        assert_eq!(c["sum"]["aggregationTemporality"], 2);
        assert_eq!(c["sum"]["dataPoints"][0]["asInt"], "2");
        assert_eq!(c["sum"]["dataPoints"][0]["startTimeUnixNano"], "10");
        let h = by("ef_engine_rpc_seconds");
        let p = &h["histogram"]["dataPoints"][0];
        assert_eq!(
            p["bucketCounts"].as_array().unwrap().len(),
            BOUNDS.len() + 1
        );
        assert_eq!(p["count"], "1");
        assert_eq!(
            by("ef_engine_connections")["gauge"]["dataPoints"][0]["asInt"],
            "3"
        );
    }
}
