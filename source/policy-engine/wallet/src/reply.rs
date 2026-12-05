//! The pipeline's `reply` object (reference/PIPELINE-STDIO.md, "The `reply` object") as a
//! `Reply` for `act()`: a chat line, one request, a `steps` sequence or a `plan` with `if`
//! items. The shapes are those the Groq stub accepted (D75), so the real pipeline's answers
//! run through the same cards, plans and sequences. The engine still checks everything.

use anyhow::{Context, Result, bail};
use engine_proto::Step;
use serde_json::{Value, json};

use crate::pipeline::{Cond, Item, OPS, Read, Reply};

/// Maps a `reply` object onto a `Reply`. Anything malformed becomes a chat line saying so.
pub fn reply(v: &Value, payer: Option<&str>) -> Reply {
    match parse(v, payer) {
        Ok(r) => r,
        Err(e) => Reply::Chat(format!("The pipeline's answer couldn't be used: {e:#}")),
    }
}

fn parse(v: &Value, payer: Option<&str>) -> Result<Reply> {
    if let Some(text) = v.get("chat") {
        return Ok(Reply::Chat(text.as_str().unwrap_or_default().to_string()));
    }
    if let Some(why) = v.get("blocked") {
        // The model's words, shown only as the reason of a refusal; cut short.
        let why: String = why
            .as_str()
            .unwrap_or("no reason given")
            .chars()
            .take(200)
            .collect();
        return Ok(Reply::Blocked(why));
    }
    if v["intent"] == "preference" {
        return pref(v);
    }
    if let Some(list) = v.get("steps") {
        let mut reqs = list
            .as_array()
            .context("\"steps\" is not a list")?
            .iter()
            .map(|r| request(r, payer))
            .collect::<Result<Vec<_>>>()?;
        return Ok(match reqs.len() {
            0 => bail!("no requests"),
            1 => Reply::Submit(reqs.remove(0)),
            _ => Reply::Sequence(
                reqs.into_iter()
                    .map(|request| Step {
                        request,
                        attachments: vec![],
                    })
                    .collect(),
            ),
        });
    }
    // "parts": what the plan was called before it could hold conditions.
    if let Some(list) = v.get("plan").or(v.get("parts")) {
        let mut items = plan(list, payer)?;
        return Ok(match items.len() {
            0 => bail!("an empty plan"),
            1 if matches!(items[0], Item::Request(_)) => {
                let Item::Request(r) = items.remove(0) else {
                    unreachable!()
                };
                Reply::Submit(r)
            }
            _ => Reply::Plan(items),
        });
    }
    Ok(Reply::Submit(request(v, payer)?))
}

/// What a `preference` may name. A URL or key never: only keystrokes set those.
pub const PREFS: &[&str] = &[
    "default_wallet",
    "batch_mode",
    "recurring_method",
    "watchdog",
    "reads",
    "planner_provider",
    "extractor_provider",
    "planner_model",
    "extractor_model",
];

/// A `preference` intent: only staged in the Preferences card (D129), so the user still
/// applies it.
fn pref(v: &Value) -> Result<Reply> {
    let name = v["name"]
        .as_str()
        .context("a preference needs a \"name\"")?;
    if !PREFS.contains(&name) {
        bail!("{name:?} is not a preference the wallet has");
    }
    let value = v["value"]
        .as_str()
        .context("a preference needs a \"value\"")?
        .trim();
    if value.is_empty()
        || value.len() > 64
        || value.contains("://")
        || value.chars().any(char::is_control)
    {
        bail!("that value can't be a preference");
    }
    Ok(Reply::Pref {
        name: name.into(),
        value: value.into(),
    })
}

/// A plan's items: requests, and `if` items with their branches.
fn plan(list: &Value, payer: Option<&str>) -> Result<Vec<Item>> {
    let list = list.as_array().context("a plan is a list")?;
    list.iter()
        .map(|v| {
            let Some(c) = v.get("if") else {
                return Ok(Item::Request(request(v, payer)?));
            };
            let field = |k: &str| {
                c[k].as_str()
                    .with_context(|| format!("\"if\" needs \"{k}\""))
            };
            let read = match field("read")? {
                "balance" => Read::Balance(
                    c["wallet"]
                        .as_str()
                        .or(payer)
                        .context("whose balance?")?
                        .into(),
                ),
                "weekly_left" => Read::WeeklyLeft(field("payee")?.into()),
                "sql" => Read::Sql(field("sql")?.into()),
                other => bail!("can't read {other:?} in a condition"),
            };
            let op = field("op")?;
            if !OPS.contains(&op) {
                bail!("unknown comparison {op:?}");
            }
            let value = match &c["value"] {
                Value::Number(n) => n.to_string(),
                other => other
                    .as_str()
                    .context("\"if\" needs a \"value\"")?
                    .to_string(),
            };
            let branch = |k: &str| v.get(k).map_or(Ok(vec![]), |b| plan(b, payer));
            Ok(Item::If(Box::new(Cond {
                read,
                op: op.into(),
                value,
                then: branch("then")?,
                otherwise: branch("else")?,
            })))
        })
        .collect()
}

/// Intents that name the paying wallet: the default one fills a null `payer`.
const PAYER_INTENTS: &[&str] = &["pay", "recurring", "swap", "mandate", "deposit"];

/// One request as the model wrote it, with the default wallet filled in, null fields left
/// out (the engine reads an absent field, not a null one) and numeric amounts made strings.
/// Everything else is the engine's to check.
fn request(v: &Value, payer: Option<&str>) -> Result<Value> {
    let mut r = v.clone();
    let o = r.as_object_mut().context("a request is a JSON object")?;
    let intent = o
        .get("intent")
        .and_then(Value::as_str)
        .context("no intent")?
        .to_string();
    if intent == "preference" {
        bail!("a preference can't be part of steps or a plan");
    }
    o.retain(|_, x| !x.is_null());
    if PAYER_INTENTS.contains(&intent.as_str()) && !o.contains_key("payer") {
        let p =
            payer.context("no wallet to pay from; add one: add wallet <name> <keystore file>")?;
        o.insert("payer".into(), json!(p));
    }
    // Only a create takes a wallet: mark_paid and cancel name just the request's number.
    if intent == "request"
        && matches!(
            o.get("action").and_then(Value::as_str),
            None | Some("create")
        )
    {
        if !o.contains_key("wallet") {
            let w = payer
                .context("no wallet to receive into; add one: add wallet <name> <keystore file>")?;
            o.insert("wallet".into(), json!(w));
        }
        if let Some(Value::Number(n)) = o.get("amount").cloned() {
            o.insert("amount".into(), json!(n.to_string()));
        }
    }
    for k in ["amounts", "caps"] {
        if let Some(Value::Array(a)) = o.get_mut(k) {
            for x in a.iter_mut() {
                if let Value::Number(n) = x {
                    *x = json!(n.to_string());
                }
            }
        }
    }
    if intent == "pay" {
        let n = o
            .get("payees")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let m = o
            .get("amounts")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if n == 0 || n != m {
            bail!("payees and amounts don't line up");
        }
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reply as the pipeline would send it; text that isn't JSON stays a string.
    fn r(text: &str, payer: Option<&str>) -> Reply {
        let v = serde_json::from_str(text).unwrap_or(Value::String(text.into()));
        reply(&v, payer)
    }

    /// What the wallet adds when it sends a request (`requested_at`), so the engine's
    /// parser can check the rest.
    fn engine_accepts(v: &Value) {
        let mut v = v.clone();
        v["requested_at"] = json!(1);
        policy_engine::input::parse(&v.to_string()).unwrap();
    }

    #[test]
    fn model_json_becomes_a_reply_the_engine_accepts() {
        let got = r(
            r#"{"intent":"pay","payer":null,"payees":["vinay"],"amounts":[0.01],"tags":[null]}"#,
            Some("savings"),
        );
        let Reply::Submit(v) = got else {
            panic!("{got:?}")
        };
        assert_eq!(
            v,
            json!({"intent":"pay","payer":"savings","payees":["vinay"],"amounts":["0.01"],"tags":[null]})
        );
        engine_accepts(&v);
        for ok in [
            r#"{"intent":"directory","changes":[{"change":"tag_add","name":"rent"},{"change":"tag_link","payee":"vinay","tag":"rent"}]}"#,
            r#"{"intent":"status","sections":["caps"]}"#,
            r#"{"intent":"history","since":"7d","month":null,"tags":["rent"],"payee":null,"status":null}"#,
            r#"{"intent":"insight","sql":"SELECT 1"}"#,
            r#"{"intent":"swap","payer":null,"sell":"ETH","buy":"USDC","exact":"sell","amount":"0.1"}"#,
            r#"{"intent":"mandate","payer":null,"action":"pause","mandates":["netflix"]}"#,
            r#"{"intent":"tx_control","action":"speed_up","target":"stuck"}"#,
            r#"{"intent":"network","action":"use","network":"ephemery","rpc":null}"#,
            r#"{"intent":"rate","base":"ETH","quote":"USDC"}"#,
            r#"{"intent":"request","wallet":null,"counterparty":"alice","amount":0.5}"#,
            r#"{"intent":"request","action":"cancel","id":3}"#,
            r#"{"intent":"request","action":"mark_paid","id":3}"#,
            r#"{"intent":"status","sections":["requests"]}"#,
        ] {
            let Reply::Submit(v) = r(ok, Some("savings")) else {
                panic!("{ok}")
            };
            engine_accepts(&v);
        }
    }

    #[test]
    fn several_requests_become_a_sequence_or_parts() {
        let Reply::Sequence(steps) = r(
            r#"{"steps":[
                {"intent":"directory","changes":[{"change":"payee_add","name":"rahul","address":"0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC","tx_cap":"5","usdc_tx_cap":"500","usdt_tx_cap":"500","weekly_cap":null}]},
                {"intent":"pay","payer":null,"payees":["rahul"],"amounts":["2"]}]}"#,
            Some("savings"),
        ) else {
            panic!()
        };
        assert_eq!(steps.len(), 2);
        for s in &steps {
            engine_accepts(&s.request);
        }
        let Reply::Plan(parts) = r(
            r#"{"parts":[{"intent":"pay","payees":["vinay"],"amounts":["1"]},{"intent":"status"}]}"#,
            Some("savings"),
        ) else {
            panic!()
        };
        assert_eq!(parts.len(), 2);
    }

    #[test]
    fn a_plan_folds_in_if_else() {
        let Reply::Plan(p) = r(
            r#"{"plan":[{"intent":"status","sections":["caps"]},
                {"if":{"read":"weekly_left","payee":"rahul","op":">=","value":0.3},
                 "then":[{"intent":"pay","payees":["rahul"],"amounts":["0.3"]}],
                 "else":[{"if":{"read":"balance","wallet":null,"op":">","value":"1"},
                          "then":[{"intent":"pay","payees":["parth"],"amounts":["0.01"]}]}]}]}"#,
            Some("savings"),
        ) else {
            panic!()
        };
        let [Item::Request(_), Item::If(c)] = p.as_slice() else {
            panic!("{p:?}")
        };
        assert_eq!(c.read, Read::WeeklyLeft("rahul".into()));
        assert_eq!(c.value, "0.3");
        let Item::Request(t) = &c.then[0] else {
            panic!()
        };
        engine_accepts(t);
        let Item::If(inner) = &c.otherwise[0] else {
            panic!()
        };
        assert_eq!(inner.read, Read::Balance("savings".into()));
        assert!(inner.otherwise.is_empty());
        for bad in [
            r#"{"plan":[{"if":{"read":"mood","op":">","value":"1"}}]}"#,
            r#"{"plan":[{"if":{"read":"balance","op":"~","value":"1"}}]}"#,
            r#"{"plan":[{"if":{"read":"sql","op":">","value":"1"}}]}"#,
        ] {
            assert!(matches!(r(bad, Some("savings")), Reply::Chat(_)), "{bad}");
        }
    }

    #[test]
    fn malformed_answers_become_chat() {
        for bad in [
            "not json",
            r#"{"op":"pipeline_allow"}"#,
            r#"{"intent":"pay","payees":["vinay"],"amounts":[]}"#,
            r#"{"intent":"pay","payees":["vinay"],"amounts":["1"]}"#, // no payer at all
            r#"{"steps":[]}"#,
        ] {
            assert!(matches!(r(bad, None), Reply::Chat(_)), "{bad}");
        }
    }

    #[test]
    fn a_preference_is_only_staged_and_a_refusal_is_kept() {
        assert_eq!(
            r(
                r#"{"intent":"preference","name":"batch_mode","value":"ask"}"#,
                None
            ),
            Reply::Pref {
                name: "batch_mode".into(),
                value: "ask".into()
            }
        );
        // Never a URL or a key, never something the wallet doesn't have, never in a plan.
        for bad in [
            r#"{"intent":"preference","name":"planner_url","value":"https://x.example"}"#,
            r#"{"intent":"preference","name":"planner_model","value":"https://x.example"}"#,
            r#"{"intent":"preference","name":"api_key","value":"sk-1"}"#,
            r#"{"plan":[{"intent":"preference","name":"watchdog","value":"off"},{"intent":"status"}]}"#,
        ] {
            assert!(matches!(r(bad, None), Reply::Chat(_)), "{bad}");
        }
        assert_eq!(
            r(r#"{"blocked":"asks for the seed phrase"}"#, None),
            Reply::Blocked("asks for the seed phrase".into())
        );
    }
}
