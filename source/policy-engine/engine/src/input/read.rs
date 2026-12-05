//! Read intents: `status`, `history`, `insight`, `activity` (live) and `rate` (declared).
//! They are answered without a card, under the same read gate as `query`.

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::types::{ReadRequest, Request};

/// `status.sections` values; absent or empty means all of them.
pub const SECTIONS: &[&str] = &[
    "wallets", "caps", "mandates", "deposits", "pending", "settings", "tags", "payees", "requests",
    "retired",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Status {
    #[allow(dead_code)]
    intent: String,
    #[serde(default)]
    sections: Vec<String>,
    #[serde(default)]
    payees: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    #[allow(dead_code)]
    intent: String,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    month: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    payee: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    limit: u32,
    #[serde(default)]
    direction: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Insight {
    #[allow(dead_code)]
    intent: String,
    sql: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rate {
    #[allow(dead_code)]
    intent: String,
    base: String,
    quote: String,
    #[serde(default)]
    amount: Option<String>,
}

/// `activity.direction` and `history.direction` values; absent means `all`.
pub const DIRECTIONS: &[&str] = &["in", "out", "all"];
/// Most rows an `activity` answer holds.
pub const MAX_ACTIVITY: u32 = 500;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Activity {
    #[allow(dead_code)]
    intent: String,
    #[serde(default)]
    wallets: Vec<String>,
    #[serde(default)]
    direction: Option<String>,
    #[serde(default)]
    counterparty: Option<String>,
    #[serde(default)]
    unsynced: bool,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    limit: u32,
}

pub fn parse(intent: &str, json: &str) -> Result<Request> {
    Ok(Request::Read(match intent {
        "status" => {
            let r: Status = serde_json::from_str(json)?;
            for (i, s) in r.sections.iter().enumerate() {
                if !SECTIONS.contains(&s.as_str()) {
                    bail!("sections[{i}]: {s:?} is not one of {}", SECTIONS.join(", "));
                }
            }
            ReadRequest::Status {
                sections: r.sections,
                payees: r
                    .payees
                    .iter()
                    .enumerate()
                    .map(|(i, p)| super::payee(p).with_context(|| format!("payees[{i}]")))
                    .collect::<Result<_>>()?,
            }
        }
        "history" => {
            let r: History = serde_json::from_str(json)?;
            if let Some(d) = &r.direction
                && !DIRECTIONS.contains(&d.as_str())
            {
                bail!("direction: {d:?} is not one of {}", DIRECTIONS.join(", "));
            }
            ReadRequest::History(engine_proto::Query::Log {
                since: r.since,
                until: r.until,
                month: r.month,
                tags: r.tags,
                payee: r.payee,
                status: r.status,
                limit: r.limit,
                format: engine_proto::LogFormat::Rows,
                direction: r.direction,
            })
        }
        "insight" => {
            let r: Insight = serde_json::from_str(json)?;
            if r.sql.trim().is_empty() {
                bail!("sql is empty");
            }
            ReadRequest::Insight { sql: r.sql }
        }
        "rate" => {
            let r: Rate = serde_json::from_str(json)?;
            let (base, quote) = (
                super::asset(&r.base).context("base")?,
                super::asset(&r.quote).context("quote")?,
            );
            if base == quote {
                bail!("base and quote are both {base}");
            }
            ReadRequest::Rate {
                base,
                quote,
                amount: r
                    .amount
                    .as_deref()
                    .map(super::decimal)
                    .transpose()
                    .context("amount")?,
            }
        }
        "activity" => {
            let r: Activity = serde_json::from_str(json)?;
            let direction = r.direction.unwrap_or_else(|| "all".into());
            if !DIRECTIONS.contains(&direction.as_str()) {
                bail!(
                    "direction: {direction:?} is not one of {}",
                    DIRECTIONS.join(", ")
                );
            }
            if r.limit > MAX_ACTIVITY {
                bail!("limit: at most {MAX_ACTIVITY}");
            }
            if r.wallets.len() > 32 {
                bail!("wallets: at most 32");
            }
            ReadRequest::Activity {
                wallets: (r.wallets.iter().enumerate())
                    .map(|(i, w)| super::name(w).with_context(|| format!("wallets[{i}]")))
                    .collect::<Result<_>>()?,
                direction,
                counterparty: r
                    .counterparty
                    .as_deref()
                    .map(super::payee)
                    .transpose()
                    .context("counterparty")?,
                unsynced: r.unsynced,
                since: match r.since {
                    Some(s) => {
                        crate::daemon::activity::since_secs(&s, 0)?;
                        Some(s.trim().to_string())
                    }
                    None => None,
                },
                limit: r.limit,
            }
        }
        other => bail!("unknown intent {other:?}"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::PayeeRef;

    fn err(intent: &str, rest: &str) -> String {
        let json = format!(r#"{{"intent":"{intent}"{rest}}}"#);
        format!("{:#}", parse(intent, &json).unwrap_err())
    }

    fn read(intent: &str, rest: &str) -> ReadRequest {
        match parse(intent, &format!(r#"{{"intent":"{intent}"{rest}}}"#)).unwrap() {
            Request::Read(r) => r,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn each_read_refuses_what_it_cant_answer() {
        let wallets = format!(r#","wallets":[{}]"#, vec![r#""w""#; 33].join(","));
        for (intent, rest, why) in [
            ("status", r#","sections":["nope"]"#, "is not one of"),
            ("status", r#","payees":["0x12"]"#, "payees[0]"),
            ("history", r#","direction":"sideways""#, "direction"),
            ("history", r#","note":"x""#, "unknown field"),
            ("insight", r#","sql":"  ""#, "sql is empty"),
            ("rate", r#","base":"ETH","quote":"eth""#, "both ETH"),
            ("rate", r#","base":"E$H","quote":"USDC""#, "base"),
            (
                "rate",
                r#","base":"ETH","quote":"USDC","amount":"0""#,
                "amount",
            ),
            ("activity", r#","direction":"both""#, "direction"),
            ("activity", r#","limit":501"#, "at most 500"),
            ("activity", &wallets, "at most 32"),
            ("activity", r#","wallets":["Bad!"]"#, "wallets[0]"),
            ("activity", r#","counterparty":"0x12""#, "counterparty"),
            ("activity", r#","since":"last tuesday""#, "since"),
            ("swap", "", "unknown intent"),
        ] {
            let e = err(intent, rest);
            assert!(e.contains(why), "{intent} {rest}: {e}");
        }
    }

    #[test]
    fn reads_are_normalised_and_defaulted() {
        assert_eq!(
            read("activity", r#","since":" 7d ","counterparty":"Rahul""#),
            ReadRequest::Activity {
                wallets: vec![],
                direction: "all".into(),
                counterparty: Some(PayeeRef::Name("rahul".into())),
                unsynced: false,
                since: Some("7d".into()),
                limit: 0,
            }
        );
        assert_eq!(
            read("rate", r#","base":" usdc ","quote":"eth","amount":"2.5""#),
            ReadRequest::Rate {
                base: "USDC".into(),
                quote: "ETH".into(),
                amount: Some("2.5".into()),
            }
        );
        assert_eq!(
            read("status", ""),
            ReadRequest::Status {
                sections: vec![],
                payees: vec![],
            }
        );
    }
}
