//! The allow-list (`allowlist.json`) and the value rule. Nothing reaches the exporter without
//! passing here: a span name or metric that isn't listed is dropped, an attribute key that
//! isn't listed is dropped, and a text value that could carry an address, a hash, a key,
//! a name or free text is replaced by [`REDACTED`].

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde_json::Value;

/// What a text value becomes when it fails [`text_ok`].
pub const REDACTED: &str = "redacted";
/// Longest text value kept.
pub const MAX_TEXT: usize = 96;
/// A run of this many hex digits or more is an address, a hash or a key (or a wei amount).
const HEX_RUN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Counter,
    Histogram,
    Gauge,
}

#[derive(Debug)]
pub struct MetricSpec {
    pub kind: Kind,
    pub labels: Vec<String>,
}

#[derive(Debug)]
pub struct Allow {
    pub spans: HashSet<String>,
    pub attributes: HashSet<String>,
    pub metrics: HashMap<String, MetricSpec>,
}

/// The compiled-in list. Its shape is checked by a unit test, so a bad edit fails the build's
/// tests rather than a user's run.
pub fn allow() -> &'static Allow {
    static ALLOW: OnceLock<Allow> = OnceLock::new();
    ALLOW.get_or_init(|| parse(include_str!("../allowlist.json")).expect("allowlist.json is valid"))
}

pub fn parse(text: &str) -> Result<Allow, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let names = |key: &str| -> Result<HashSet<String>, String> {
        let list = v[key].as_array().ok_or(format!("{key} is not a list"))?;
        list.iter()
            .map(|n| {
                n.as_str()
                    .filter(|s| name_ok(s))
                    .map(str::to_string)
                    .ok_or(format!("bad name in {key}: {n}"))
            })
            .collect()
    };
    let mut metrics = HashMap::new();
    for (name, spec) in v["metrics"].as_object().ok_or("metrics is not an object")? {
        if !metric_name_ok(name) {
            return Err(format!("bad metric name {name}"));
        }
        let kind = match spec["kind"].as_str() {
            Some("counter") if name.ends_with("_total") => Kind::Counter,
            Some("histogram") if name.ends_with("_seconds") => Kind::Histogram,
            Some("gauge") => Kind::Gauge,
            _ => {
                return Err(format!(
                    "bad kind for {name} (counters end _total, histograms _seconds)"
                ));
            }
        };
        let labels = (spec["labels"].as_array().ok_or(format!("{name}: labels"))?)
            .iter()
            .map(|l| {
                l.as_str()
                    .filter(|s| metric_name_ok(s))
                    .map(str::to_string)
                    .ok_or(format!("{name}: bad label {l}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        metrics.insert(name.clone(), MetricSpec { kind, labels });
    }
    Ok(Allow {
        spans: names("spans")?,
        attributes: names("attributes")?,
        metrics,
    })
}

/// `a.b_c`: lower-case words joined by dots.
fn name_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.split('.').all(|w| {
            !w.is_empty()
                && w.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        })
}

fn metric_name_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// A text value that may leave the process: short, from a small alphabet, and with no long run
/// of hex digits. Codes (`ok`, `E_UNGROUNDED`), intents, network names, model names
/// (`openrouter/free`, `llama3.1:8b`) pass; addresses, hashes, amounts in wei, sentences,
/// e-mail addresses and URLs with a query do not.
pub fn text_ok(s: &str) -> bool {
    // `//`: a URL, whose path may hold a provider's key.
    if s.len() > MAX_TEXT || s.contains("//") {
        return false;
    }
    let mut run = 0;
    for c in s.chars() {
        if !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '/' | '-')) {
            return false;
        }
        run = if c.is_ascii_hexdigit() { run + 1 } else { 0 };
        if run >= HEX_RUN {
            return false;
        }
    }
    true
}

pub fn clean(s: &str) -> String {
    if text_ok(s) {
        s.to_string()
    } else {
        REDACTED.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compiled_in_list_parses_and_names_its_metrics_by_kind() {
        let a = allow();
        assert!(a.spans.contains("engine.message"));
        assert!(a.attributes.contains("result.code"));
        assert_eq!(a.metrics["ef_engine_requests_total"].kind, Kind::Counter);
        assert_eq!(a.metrics["ef_engine_rpc_seconds"].kind, Kind::Histogram);
        assert_eq!(a.metrics["ef_engine_connections"].kind, Kind::Gauge);
    }

    #[test]
    fn a_list_with_a_misnamed_counter_is_refused() {
        let bad =
            r#"{"spans":[],"attributes":[],"metrics":{"ef_x":{"kind":"counter","labels":[]}}}"#;
        assert!(parse(bad).is_err());
        let bad = r#"{"spans":["Engine Message"],"attributes":[],"metrics":{}}"#;
        assert!(parse(bad).is_err());
    }

    #[test]
    fn codes_intents_networks_and_model_names_pass() {
        for s in [
            "ok",
            "E_UNGROUNDED",
            "pay",
            "sepolia",
            "openrouter/free",
            "llama3.1:8b",
            "meta-llama/llama-3.3-70b-instruct:free",
            "",
            "1794571200",
        ] {
            assert!(text_ok(s), "{s}");
        }
    }

    #[test]
    fn addresses_hashes_amounts_text_and_urls_are_redacted() {
        for s in [
            "0x52908400098527886E0F7030069857D2E4169EE7",
            "0xabcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
            "1000000000000000000",
            "pay rahul 0.01",
            "alice@example.com",
            "https://rpc.example/v3?key=x",
            "https://eth-sepolia.g.alchemy.com/v2/AbCdEfGhIjKlMnOp",
            "deadbeefdeadbeef",
            &"a".repeat(MAX_TEXT + 1),
        ] {
            assert_eq!(clean(s), REDACTED, "{s}");
        }
    }
}
