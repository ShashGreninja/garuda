//! Cumulative counters, histograms and gauges, kept in memory and sent as a whole every few
//! seconds (OTLP cumulative temporality, which Prometheus expects).

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::allow::{self, Kind};

/// Histogram bucket bounds, in seconds: from a cached read to a card the user thought about.
pub const BOUNDS: [f64; 16] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0,
];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub service: &'static str,
    pub name: String,
    /// In the order the allow-list declares them; every declared label is present.
    pub labels: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Counter(u64),
    Gauge(i64),
    Histogram {
        count: u64,
        sum: f64,
        buckets: [u64; BOUNDS.len() + 1],
    },
}

pub enum Update {
    Add(u64),
    Set(i64),
    Observe(f64),
}

#[derive(Default)]
pub struct Registry {
    map: Mutex<BTreeMap<Key, Value>>,
}

impl Registry {
    /// Applies `u` to the metric `name` with `labels`. False when the name isn't listed, the
    /// update doesn't fit its kind, or the value is out of range; nothing changes then.
    /// Labels the list doesn't declare are ignored, missing ones are empty, values that fail
    /// the value rule become `redacted`.
    pub fn record(
        &self,
        service: &'static str,
        name: &str,
        labels: &[(&str, &str)],
        u: Update,
    ) -> bool {
        let Some(spec) = allow::allow().metrics.get(name) else {
            return false;
        };
        let ok = match (&u, spec.kind) {
            (Update::Add(_), Kind::Counter) | (Update::Set(_), Kind::Gauge) => true,
            (Update::Observe(v), Kind::Histogram) => v.is_finite() && *v >= 0.0,
            _ => false,
        };
        if !ok {
            return false;
        }
        let labels = (spec.labels.iter())
            .map(|l| {
                let v = labels.iter().find(|(k, _)| k == l).map_or("", |(_, v)| v);
                (l.clone(), allow::clean(v))
            })
            .collect();
        let key = Key {
            service,
            name: name.to_string(),
            labels,
        };
        let mut map = self.map.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(key).or_insert_with(|| match spec.kind {
            Kind::Counter => Value::Counter(0),
            Kind::Gauge => Value::Gauge(0),
            Kind::Histogram => Value::Histogram {
                count: 0,
                sum: 0.0,
                buckets: [0; BOUNDS.len() + 1],
            },
        });
        match (entry, u) {
            (Value::Counter(c), Update::Add(n)) => *c = c.saturating_add(n),
            (Value::Gauge(g), Update::Set(n)) => *g = n,
            (
                Value::Histogram {
                    count,
                    sum,
                    buckets,
                },
                Update::Observe(v),
            ) => {
                *count += 1;
                *sum += v;
                let i = BOUNDS.iter().position(|b| v <= *b).unwrap_or(BOUNDS.len());
                buckets[i] += 1;
            }
            _ => return false,
        }
        true
    }

    pub fn snapshot(&self) -> Vec<(Key, Value)> {
        let map = self.map.lock().unwrap_or_else(|p| p.into_inner());
        map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_add_up_per_label_set_in_declared_order() {
        let r = Registry::default();
        let labels = [("code", "ok"), ("intent", "pay"), ("extra", "dropped")];
        assert!(r.record(
            "policy-engine",
            "ef_engine_requests_total",
            &labels,
            Update::Add(1)
        ));
        assert!(r.record(
            "policy-engine",
            "ef_engine_requests_total",
            &labels,
            Update::Add(2)
        ));
        let snap = r.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(
            snap[0].0.labels,
            vec![
                ("intent".into(), "pay".into()),
                ("code".into(), "ok".into())
            ]
        );
        assert_eq!(snap[0].1, Value::Counter(3));
    }

    #[test]
    fn unknown_names_wrong_kinds_and_bad_values_change_nothing() {
        let r = Registry::default();
        assert!(!r.record("w", "ef_not_listed_total", &[], Update::Add(1)));
        assert!(!r.record("w", "ef_engine_requests_total", &[], Update::Observe(1.0)));
        assert!(!r.record("w", "ef_engine_rpc_seconds", &[], Update::Observe(f64::NAN)));
        assert!(!r.record("w", "ef_engine_rpc_seconds", &[], Update::Observe(-1.0)));
        assert!(r.snapshot().is_empty());
    }

    #[test]
    fn a_label_holding_an_address_is_redacted() {
        let r = Registry::default();
        let addr = "0x52908400098527886E0F7030069857D2E4169EE7";
        r.record(
            "w",
            "ef_engine_requests_total",
            &[("intent", addr)],
            Update::Add(1),
        );
        assert_eq!(r.snapshot()[0].0.labels[0].1, allow::REDACTED);
    }

    #[test]
    fn histograms_count_into_the_first_bucket_that_holds_the_value() {
        let r = Registry::default();
        for v in [0.001, 0.3, 0.3, 9999.0] {
            r.record("e", "ef_engine_rpc_seconds", &[], Update::Observe(v));
        }
        let Value::Histogram { count, buckets, .. } = &r.snapshot()[0].1 else {
            panic!("not a histogram")
        };
        assert_eq!(*count, 4);
        assert_eq!(buckets[0], 1);
        assert_eq!(buckets[6], 2); // 0.25 < 0.3 <= 0.5
        assert_eq!(buckets[BOUNDS.len()], 1);
    }
}
