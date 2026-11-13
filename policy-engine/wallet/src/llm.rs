//! Groq as the pipeline's model, for testing (D75). It turns what the user typed into one
//! JSON action, which `reply` maps onto the same `Reply` the mock produces; the engine still
//! checks everything. The model never produces admin requests: those are fixed commands
//! (`pipeline::is_command`) that never reach it. It never sees a password.
//!
//! Test build: it sees the directory, the history schema and query rows (D75). The real
//! pipeline (I36) replaces this.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use engine_proto::Step;
use serde_json::{Value, json};

use crate::pipeline::Reply;

const URL: &str = "https://api.groq.com/openai/v1/chat/completions";
const DEFAULT_MODEL: &str = "qwen/qwen3.8-27b";

#[derive(Clone)]
pub struct Groq {
    key: String,
    pub model: String,
}

impl Groq {
    /// `GROQ_API_KEY`, else `~/.config/wallet/groq.key`. None: the wallet uses the mock.
    pub fn from_env() -> Option<Groq> {
        let key = std::env::var("GROQ_API_KEY").ok().or_else(|| {
            let home = std::env::var_os("HOME")?;
            std::fs::read_to_string(PathBuf::from(home).join(".config/wallet/groq.key")).ok()
        })?;
        let key = key.trim().to_string();
        // It goes into a curl config line, so nothing that could end the quoted value.
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return None;
        }
        let model = std::env::var("GROQ_MODEL")
            .ok()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_MODEL.into());
        Some(Groq { key, model })
    }

    /// One chat completion. `json`: the reply must be a JSON object.
    /// Runs `curl` with the key in a config block on stdin, so it never shows in `ps`.
    pub fn chat(&self, messages: &[Value], json: bool) -> Result<String> {
        let mut body = json!({"model": self.model, "temperature": 0, "messages": messages});
        if json {
            body["response_format"] = json!({"type": "json_object"});
        }
        // Inside a quoted curl config value only `\` and `"` need escaping.
        let body = body.to_string().replace('\\', "\\\\").replace('"', "\\\"");
        let config = format!(
            "url = \"{URL}\"\nheader = \"Authorization: Bearer {}\"\n\
             header = \"Content-Type: application/json\"\ndata-binary = \"{body}\"\n",
            self.key
        );
        let mut child = Command::new("curl")
            .args([
                "-sS",
                "--max-time",
                "60",
                "--fail-with-body",
                "--config",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("running curl (is it installed?)")?;
        child
            .stdin
            .take()
            .context("curl stdin")?
            .write_all(config.as_bytes())?;
        let out = child.wait_with_output()?;
        let text = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() {
            let detail: String = text.chars().take(300).collect();
            bail!(
                "Groq call failed: {} {detail}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let v: Value = serde_json::from_str(&text).context("Groq's reply is not JSON")?;
        v["choices"][0]["message"]["content"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| anyhow!("Groq's reply has no message: {}", v["error"]))
    }
}

/// The instructions for turning a request into pipeline outputs (docs/PIPELINE-OUTPUT.md
/// section 3). `directory`, `schema` and `tags` are the engine's answers to those queries,
/// or null while pipeline reads are off.
pub fn system(directory: &Value, schema: &Value, tags: &Value, payer: Option<&str>) -> String {
    let known = |v: &Value| {
        if v.is_null() {
            "(not available: pipeline reads are off; the user can type `allow reads`)".to_string()
        } else {
            v.to_string()
        }
    };
    format!(
        r#"You are the request interpreter of a crypto wallet on an Ethereum testnet. Read the user's message and answer with exactly one JSON object: a request, {{"steps":[<request>, ...]}}, {{"parts":[<request>, ...]}}, or {{"chat":"<a short answer or a question back to the user>"}}.

A request is one of these intents. Amounts are ETH as decimal strings, never wei. "payer" may be null for the default wallet.
{{"intent":"pay","payer":null,"payees":["<saved payee name or 0x address>"],"amounts":["0.01"],"tags":["<suggested tag or null>"]}}
{{"intent":"recurring","payer":null,"payees":["vinay"],"amounts":["0.01"],"starts":["YYYY-MM-DD"],"every":["day"|"week"|"month"],"counts":[4],"caps":["0.01"]}}
{{"intent":"config","changes":[<change>, ...]}}
{{"intent":"swap","payer":null,"sell":"ETH","buy":"USDC","exact":"sell"|"buy","amount":"0.1"}}
{{"intent":"mandate","payer":null,"action":"pause"|"resume"|"cancel"|"revoke","mandates":["<payee name or #id>"]}}   (no "mandates" for revoke)
{{"intent":"deposit","payer":null,"action":"fund","deposit":"0.1","gas":"0.01"}}   or   {{"intent":"deposit","payer":null,"action":"withdraw","amount":"0.1"|"all"}}
{{"intent":"tx_control","action":"speed_up"|"cancel","target":"stuck"}}
{{"intent":"network","action":"use","network":"sepolia"|"ephemery"|"hoodi","rpc":"<provider name or null>"}}   (add_rpc: also "rpc" and "url")
{{"intent":"status","sections":["wallets","caps","mandates","deposits","pending","settings","tags","payees"]}}   (leave out sections for everything)
{{"intent":"history","since":"7d"|"24h"|"2026-06-01"|null,"month":"2026-06"|null,"tags":["<tag>"],"payee":"<name or 0x address>"|null,"status":"pending"|"sent"|"reverted"|null}}
{{"intent":"insight","sql":"<one SQLite SELECT over the history tables>"}}
{{"intent":"rate","base":"ETH","quote":"USDC","amount":"1"}}

A <change> is one of:
{{"change":"payee_add","name":"<name>","address":"0x...","tx_cap":"<ETH>"|null,"weekly_cap":"<ETH>"|null}}
{{"change":"payee_set_cap","name":"<name>","tx_cap":"<ETH or none>","weekly_cap":"<ETH or none>"}}  (leave out a cap that doesn't change)
{{"change":"payee_remove","name":"<name>"}}
{{"change":"tag_add","name":"<name>"}}
{{"change":"tag_link","payee":"<name>","tag":"<tag>"}}   (payments to this payee get this tag by default)
{{"change":"tag_unlink","payee":"<name>"}}

Rules:
- Lists in one request line up: payees[i] gets amounts[i] (and tags[i], starts[i], ...).
- Use a payee's saved name when the user names one. Never invent an address; use one only if the user typed it.
- Tags: tags[i] is your suggestion for what payment i is for, a short lowercase name. Prefer an existing tag; you may suggest a new one, and the user confirms or changes it on the approval card. Use null when nothing is said about the purpose. Recurring requests take no tags.
- "How much / when / how many" questions are "insight". Amounts are in *_gwei columns (1 ETH = 1e9 gwei); only count rows with status 'sent' or 'confirmed' as spent unless asked otherwise. Time is unix seconds UTC: use unixepoch('now','-7 days') and the like.
- "Show / list my payments" is "history". Balances, caps and what is left of them, recurring payments, settings, tags and payees are "status" with the sections asked about.
- One message that asks for several things that depend on each other (add a payee, then pay them; swap, then pay) is "steps", in the order they must run. Several independent things (pay vinay, and what's my balance) are "parts", one request each.
- The user may attach files (an invoice, a bill); their text follows the message after "Attached file". Take the payee and amount from them when the user asks to pay "this". Never put the files in your answer.
- If something needed is missing or unclear, use "chat" to ask. Passwords, allowing reads, adding wallets, the batching mode, the watchdog, clearing pending payments, rotating the executor and calibrating are commands the user types themselves; tell them the command (`set password`, `allow reads`, `add wallet <name> <keystore file>`, `batch mode A|B|B.1|B.2`, `watchdog on|off`, `clear pending`).

Default wallet: {}
Saved wallets and payees: {}
Existing tags: {}
History schema: {}"#,
        payer.unwrap_or("(none yet)"),
        known(directory),
        known(tags),
        known(schema),
    )
}

/// Maps the model's JSON onto a `Reply`. Anything malformed becomes a chat line saying so.
pub fn reply(content: &str, payer: Option<&str>) -> Reply {
    match parse(content, payer) {
        Ok(r) => r,
        Err(e) => Reply::Chat(format!("The model's answer couldn't be used: {e:#}")),
    }
}

fn parse(content: &str, payer: Option<&str>) -> Result<Reply> {
    let v: Value = serde_json::from_str(content.trim()).context("not JSON")?;
    if let Some(text) = v.get("chat") {
        return Ok(Reply::Chat(text.as_str().unwrap_or_default().to_string()));
    }
    for key in ["steps", "parts"] {
        let Some(list) = v.get(key) else { continue };
        let mut reqs = list
            .as_array()
            .with_context(|| format!("\"{key}\" is not a list"))?
            .iter()
            .map(|r| request(r, payer))
            .collect::<Result<Vec<_>>>()?;
        return Ok(match (reqs.len(), key) {
            (0, _) => bail!("no requests"),
            (1, _) => Reply::Submit(reqs.remove(0)),
            (_, "steps") => Reply::Sequence(
                reqs.into_iter()
                    .map(|request| Step {
                        request,
                        attachments: vec![],
                    })
                    .collect(),
            ),
            _ => Reply::Parts(reqs),
        });
    }
    Ok(Reply::Submit(request(&v, payer)?))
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
    o.retain(|_, x| !x.is_null());
    if PAYER_INTENTS.contains(&intent.as_str()) && !o.contains_key("payer") {
        let p =
            payer.context("no wallet to pay from; add one: add wallet <name> <keystore file>")?;
        o.insert("payer".into(), json!(p));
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

/// Messages asking for a short answer to `question` from a query's result.
pub fn answer_messages(question: &str, sql: &str, data: &Value) -> Vec<Value> {
    vec![
        json!({"role": "system", "content": "You answer a wallet user's question from the result of a query over their payment history. Reply in one or two plain sentences. Amounts are already converted: columns ending in _eth hold ETH as exact decimal strings; repeat them as given and never convert them. If the result doesn't answer the question, say so."}),
        json!({"role": "user", "content": json!({"question": question, "sql": sql, "result": data}).to_string()}),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the wallet adds when it sends a request (`requested_at`), so the engine's
    /// parser can check the rest.
    fn engine_accepts(v: &Value) {
        let mut v = v.clone();
        v["requested_at"] = json!(1);
        policy_engine::input::parse(&v.to_string()).unwrap();
    }

    #[test]
    fn model_json_becomes_a_reply_the_engine_accepts() {
        let r = reply(
            r#"{"intent":"pay","payer":null,"payees":["vinay"],"amounts":[0.01],"tags":[null]}"#,
            Some("savings"),
        );
        let Reply::Submit(v) = r else { panic!("{r:?}") };
        assert_eq!(
            v,
            json!({"intent":"pay","payer":"savings","payees":["vinay"],"amounts":["0.01"],"tags":[null]})
        );
        engine_accepts(&v);
        for ok in [
            r#"{"intent":"config","changes":[{"change":"tag_add","name":"rent"},{"change":"tag_link","payee":"vinay","tag":"rent"}]}"#,
            r#"{"intent":"status","sections":["caps"]}"#,
            r#"{"intent":"history","since":"7d","month":null,"tags":["rent"],"payee":null,"status":null}"#,
            r#"{"intent":"insight","sql":"SELECT 1"}"#,
            r#"{"intent":"swap","payer":null,"sell":"ETH","buy":"USDC","exact":"sell","amount":"0.1"}"#,
            r#"{"intent":"mandate","payer":null,"action":"pause","mandates":["netflix"]}"#,
            r#"{"intent":"tx_control","action":"speed_up","target":"stuck"}"#,
            r#"{"intent":"network","action":"use","network":"ephemery","rpc":null}"#,
            r#"{"intent":"rate","base":"ETH","quote":"USDC"}"#,
        ] {
            let Reply::Submit(v) = reply(ok, Some("savings")) else {
                panic!("{ok}")
            };
            engine_accepts(&v);
        }
    }

    /// Calls Groq for real: `cargo test -p wallet -- --ignored` with a key set.
    #[test]
    #[ignore]
    fn live_groq_turns_a_sentence_into_a_payment() {
        let g = Groq::from_env().expect("no Groq key");
        let dir = json!({"payers": [{"name": "savings", "address": "0x0000000000000000000000000000000000000001"}],
                         "payees": [{"name": "vinay", "address": "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"}]});
        let sys = json!({"role": "system", "content": system(&dir, &Value::Null, &Value::Null, Some("savings"))});
        let ask = |text: &str| {
            let content = g
                .chat(
                    &[sys.clone(), json!({"role": "user", "content": text})],
                    true,
                )
                .unwrap();
            (reply(&content, Some("savings")), content)
        };
        let (Reply::Submit(v), content) = ask("send vinay a hundredth of an eth") else {
            panic!()
        };
        assert_eq!(v["payees"], json!(["vinay"]), "{content}");
        assert_eq!(v["amounts"], json!(["0.01"]), "{content}");

        let (r, content) = ask(
            "add rahul 0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC as a payee with a cap of 5 ETH and send him 2 ETH",
        );
        let Reply::Sequence(steps) = r else {
            panic!("{content}")
        };
        assert_eq!(steps[0].request["intent"], "config", "{content}");
        assert_eq!(steps[1].request["amounts"], json!(["2"]), "{content}");

        let (r, content) = ask("pay vinay 0.01 for his loan installment, and what's my balance?");
        let Reply::Parts(parts) = r else {
            panic!("{content}")
        };
        assert_eq!(parts[0]["intent"], "pay", "{content}");
        assert_eq!(parts[1]["intent"], "status", "{content}");

        // The one-line answer repeats the amount the wallet already converted.
        let data = json!({"columns": ["rent_eth"], "rows": [["2"]], "truncated": false});
        let said = g
            .chat(
                &answer_messages(
                    "how much did I spend on rent this week?",
                    "SELECT ...",
                    &data,
                ),
                false,
            )
            .unwrap();
        assert!(said.contains('2') && !said.contains("0.002"), "{said}");
    }

    #[test]
    fn several_requests_become_a_sequence_or_parts() {
        let Reply::Sequence(steps) = reply(
            r#"{"steps":[
                {"intent":"config","changes":[{"change":"payee_add","name":"rahul","address":"0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC","tx_cap":"5","weekly_cap":null}]},
                {"intent":"pay","payer":null,"payees":["rahul"],"amounts":["2"]}]}"#,
            Some("savings"),
        ) else {
            panic!()
        };
        assert_eq!(steps.len(), 2);
        for s in &steps {
            engine_accepts(&s.request);
        }
        let Reply::Parts(parts) = reply(
            r#"{"parts":[{"intent":"pay","payees":["vinay"],"amounts":["1"]},{"intent":"status"}]}"#,
            Some("savings"),
        ) else {
            panic!()
        };
        assert_eq!(parts.len(), 2);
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
            assert!(matches!(reply(bad, None), Reply::Chat(_)), "{bad}");
        }
    }
}
