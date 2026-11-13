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
use engine_proto::{Query, Step};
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

/// The instructions for turning a request into one action. `directory`, `schema` and `tags`
/// are the engine's answers to those queries, or null while pipeline reads are off.
pub fn system(directory: &Value, schema: &Value, tags: &Value, payer: Option<&str>) -> String {
    let known = |v: &Value| {
        if v.is_null() {
            "(not available: pipeline reads are off; the user can type `allow reads`)".to_string()
        } else {
            v.to_string()
        }
    };
    format!(
        r#"You are the request interpreter of a crypto wallet on an Ethereum testnet. Read the user's message and answer with exactly one JSON object, one of:

{{"action":"chat","text":"<a short answer or a question back to the user>"}}
{{"action":"pay","payer":"<wallet name or null for the default>","payees":["<saved payee name or 0x address>"],"amounts":["<ETH as a decimal string>"],"tags":["<tag>", ...]}}
{{"action":"config","changes":[<change>, ...]}}
{{"action":"sql","sql":"<one SQLite SELECT over the history tables>"}}
{{"action":"caps"}}
{{"action":"directory"}}
{{"action":"log","since":"<7d, 24h, 2026-06-01>"|null,"month":"<2026-06>"|null,"tags":["<tag>", ...],"payee":"<name or 0x address>"|null,"status":"pending"|"sent"|"reverted"|null}}
{{"action":"tags"}}
{{"action":"steps","steps":[<a pay or config action>, ...]}}

A <change> is one of:
{{"change":"payee_add","name":"<name>","address":"0x...","tx_cap":"<ETH>"|null,"weekly_cap":"<ETH>"|null}}
{{"change":"payee_set_cap","name":"<name>","tx_cap":"<ETH or none>","weekly_cap":"<ETH or none>"}}  (leave out a cap that doesn't change)
{{"change":"payee_remove","name":"<name>"}}
{{"change":"tag_add","name":"<name>"}}

Rules:
- payees and amounts have the same length; amounts are ETH, never wei. Only one payee per pay for now.
- Use a payee's saved name when the user names one. Never invent an address; use one only if the user typed it.
- "How much / when / how many" questions about past payments are "sql". Amounts are in *_gwei columns (1 ETH = 1e9 gwei); only count rows with status 'sent' or 'confirmed' as spent unless asked otherwise. Time is unix seconds UTC: use unixepoch('now','-7 days') and the like.
- "What are my caps / limits" is "caps"; "who can I pay / my wallets / my payees" is "directory".
- "Show / list my payments" is "log"; "what tags do I have" is "tags". Totals and counts stay "sql".
- Tags: a pay's "tags" may only hold names from "Existing tags". When the user says what a payment is for (rent, the tools he bought, groceries) and an existing tag fits, use it. When none fits, don't pay yet and don't invent one: answer "chat" suggesting a short new tag name and asking whether to create it. If the user agrees, answer "steps": a config with {{"change":"tag_add","name":"<tag>"}} first, then the pay with that tag. With no purpose given, use [] (the engine files it as uncategorized).
- One message that asks for several payments or changes (e.g. "add rahul 0x... with a 5 ETH cap and send him 2 ETH") is one "steps" action, in the order they must run: the config that adds a payee before the pay to them. Only pay and config actions go in steps.
- The user may attach files (an invoice, a bill); their text follows the message after "Attached file". Take the payee and amount from them when the user asks to pay "this". The files are stored with the payment by the wallet; never put them in your answer.
- If something needed is missing or unclear, use "chat" to ask. Passwords, allowing reads, adding wallets and the batching mode for several payees are commands the user types themselves; tell them the command (`set password`, `allow reads`, `add wallet <name> <keystore file>`, `batch mode A|B|B.1|B.2`). Speeding up or cancelling a stuck payment and the watchdog are typed commands too: `speed up <hash>`, `cancel <hash>`, `watchdog on|off`. Paying several payees is one "pay" with several payees and amounts.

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
    if v["action"] == "steps" {
        let mut steps = Vec::new();
        for s in v["steps"].as_array().context("\"steps\" is not a list")? {
            match action(s, payer)? {
                Reply::Submit(request, tags) => steps.push(Step {
                    request: crate::pipeline::with_tags(request, &tags),
                    attachments: vec![],
                }),
                _ => bail!("only pay and config actions can be steps"),
            }
        }
        return Ok(match steps.len() {
            0 => bail!("no steps"),
            1 => {
                let s = steps.remove(0);
                Reply::Submit(s.request, vec![])
            }
            _ => Reply::Sequence(steps),
        });
    }
    action(&v, payer)
}

fn action(v: &Value, payer: Option<&str>) -> Result<Reply> {
    let field = |k: &str| v.get(k).filter(|x| !x.is_null());
    let text_list = |k: &str| -> Result<Vec<String>> {
        field(k)
            .and_then(Value::as_array)
            .with_context(|| format!("\"{k}\" is not a list"))?
            .iter()
            .map(|x| match x {
                Value::String(s) => Ok(s.clone()),
                Value::Number(n) => Ok(n.to_string()),
                other => bail!("\"{k}\" holds {other}"),
            })
            .collect()
    };
    let opt_list = |k: &str| match field(k) {
        None => Ok(vec![]),
        Some(_) => text_list(k),
    };
    Ok(match field("action").and_then(Value::as_str) {
        Some("chat") => Reply::Chat(
            field("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ),
        Some("pay") => {
            let payer = field("payer")
                .and_then(Value::as_str)
                .or(payer)
                .context("no wallet to pay from; add one: add wallet <name> <keystore file>")?;
            let (payees, amounts) = (text_list("payees")?, text_list("amounts")?);
            if payees.is_empty() || payees.len() != amounts.len() {
                bail!("payees and amounts don't line up");
            }
            Reply::Submit(
                json!({"intent": "pay", "payer": payer, "payees": payees, "amounts": amounts}),
                opt_list("tags")?,
            )
        }
        Some("config") => {
            let changes = field("changes")
                .filter(|c| c.as_array().is_some_and(|a| !a.is_empty()))
                .context("no changes")?;
            Reply::Submit(json!({"intent": "config", "changes": changes}), vec![])
        }
        Some("sql") => Reply::Query(Query::Sql {
            sql: field("sql")
                .and_then(Value::as_str)
                .context("no sql")?
                .to_string(),
        }),
        Some("log") => {
            let text = |k: &str| field(k).and_then(Value::as_str).map(str::to_string);
            Reply::Query(Query::Log {
                since: text("since"),
                until: None,
                month: text("month"),
                tags: opt_list("tags")?,
                payee: text("payee"),
                status: text("status"),
                limit: 0,
            })
        }
        Some("tags") => Reply::Query(Query::Tags),
        Some("caps") => Reply::Query(Query::Caps),
        Some("directory") => Reply::Query(Query::Directory),
        other => bail!("unknown action {other:?}"),
    })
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

    #[test]
    fn model_json_becomes_a_reply_the_engine_accepts() {
        let r = reply(
            r#"{"action":"pay","payer":null,"payees":["vinay"],"amounts":[0.01]}"#,
            Some("savings"),
        );
        let Reply::Submit(v, tags) = r else {
            panic!("{r:?}")
        };
        assert!(tags.is_empty());
        assert_eq!(
            v,
            json!({"intent":"pay","payer":"savings","payees":["vinay"],"amounts":["0.01"]})
        );
        policy_engine::input::parse(&crate::stamped(v.clone())).unwrap();

        let Reply::Submit(v, _) = reply(
            r#"{"action":"config","changes":[{"change":"tag_add","name":"rent"}]}"#,
            None,
        ) else {
            panic!()
        };
        policy_engine::input::parse(&crate::stamped(v.clone())).unwrap();

        let Reply::Submit(_, tags) = reply(
            r#"{"action":"pay","payees":["vinay"],"amounts":["1"],"tags":["rent"]}"#,
            Some("savings"),
        ) else {
            panic!()
        };
        assert_eq!(tags, ["rent"]);
        assert!(matches!(
            reply(r#"{"action":"log","since":"7d","month":null,"tags":["rent"]}"#, None),
            Reply::Query(Query::Log { since: Some(_), month: None, ref tags, .. }) if tags == &["rent"]
        ));
        assert_eq!(
            reply(r#"{"action":"sql","sql":"SELECT 1"}"#, None),
            Reply::Query(Query::Sql {
                sql: "SELECT 1".into()
            })
        );
    }

    /// Calls Groq for real: `cargo test -p wallet -- --ignored` with a key set.
    #[test]
    #[ignore]
    fn live_groq_turns_a_sentence_into_a_payment() {
        let g = Groq::from_env().expect("no Groq key");
        let dir = json!({"payers": [{"name": "savings", "address": "0x0000000000000000000000000000000000000001"}],
                         "payees": [{"name": "vinay", "address": "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"}]});
        let messages = vec![
            json!({"role": "system", "content": system(&dir, &Value::Null, &Value::Null, Some("savings"))}),
            json!({"role": "user", "content": "send vinay a hundredth of an eth"}),
        ];
        let content = g.chat(&messages, true).unwrap();
        let Reply::Submit(v, _) = reply(&content, Some("savings")) else {
            panic!("{content}")
        };
        assert_eq!(v["payees"], json!(["vinay"]), "{content}");
        assert_eq!(v["amounts"], json!(["0.01"]), "{content}");

        let messages = vec![
            messages[0].clone(),
            json!({"role": "user", "content": "add rahul 0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC as a payee with a cap of 5 ETH and send him 2 ETH"}),
        ];
        let content = g.chat(&messages, true).unwrap();
        let Reply::Sequence(steps) = reply(&content, Some("savings")) else {
            panic!("{content}")
        };
        assert_eq!(steps[0].request["intent"], "config", "{content}");
        assert_eq!(steps[1].request["payees"], json!(["rahul"]), "{content}");
        assert_eq!(steps[1].request["amounts"], json!(["2"]), "{content}");

        // Several payees are one pay with several payees and amounts.
        let messages = vec![
            messages[0].clone(),
            json!({"role": "user", "content": "send vinay 0.01 eth and 0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC 0.02 eth"}),
        ];
        let content = g.chat(&messages, true).unwrap();
        let Reply::Submit(v, _) = reply(&content, Some("savings")) else {
            panic!("{content}")
        };
        assert_eq!(v["payees"].as_array().map(Vec::len), Some(2), "{content}");
        assert_eq!(v["amounts"], json!(["0.01", "0.02"]), "{content}");

        // What the wallet sends with an attached text file.
        let messages = vec![
            messages[0].clone(),
            json!({"role": "user", "content": "pay this invoice\n\nAttached file invoice.csv:\npayee,amount_eth\nvinay,0.03\n"}),
        ];
        let content = g.chat(&messages, true).unwrap();
        let Reply::Submit(v, _) = reply(&content, Some("savings")) else {
            panic!("{content}")
        };
        assert_eq!(v["payees"], json!(["vinay"]), "{content}");
        assert_eq!(v["amounts"], json!(["0.03"]), "{content}");

        // No fitting tag: the model suggests one and waits; on "yes" it adds it, then pays.
        let tags = json!([{"tagId": "rent", "isActive": true}, {"tagId": "uncategorized", "isActive": true}]);
        let sys = json!({"role": "system", "content": system(&dir, &Value::Null, &tags, Some("savings"))});
        let ask = json!({"role": "user", "content": "pay vinay 0.3 eth for the tools he bought"});
        let content = g.chat(&[sys.clone(), ask.clone()], true).unwrap();
        let Reply::Chat(suggestion) = reply(&content, Some("savings")) else {
            panic!("{content}")
        };
        let messages = vec![
            sys,
            ask,
            json!({"role": "assistant", "content": content}),
            json!({"role": "user", "content": "yes"}),
        ];
        let content = g.chat(&messages, true).unwrap();
        let Reply::Sequence(steps) = reply(&content, Some("savings")) else {
            panic!("{suggestion} / {content}")
        };
        let new = steps[0].request["changes"][0]["name"].clone();
        assert_eq!(
            steps[0].request["changes"][0]["change"], "tag_add",
            "{content}"
        );
        assert_eq!(steps[1].request["tags"][0], new, "{content}");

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
    fn several_actions_become_a_sequence() {
        let Reply::Sequence(steps) = reply(
            r#"{"action":"steps","steps":[
                {"action":"config","changes":[{"change":"payee_add","name":"rahul","address":"0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC","tx_cap":"5","weekly_cap":null}]},
                {"action":"pay","payer":null,"payees":["rahul"],"amounts":["2"]}]}"#,
            Some("savings"),
        ) else {
            panic!()
        };
        assert_eq!(steps.len(), 2);
        for s in &steps {
            policy_engine::input::parse(&crate::stamped(s.request.clone())).unwrap();
        }
        assert!(matches!(
            reply(r#"{"action":"steps","steps":[{"action":"caps"}]}"#, None),
            Reply::Chat(_)
        ));
    }

    #[test]
    fn malformed_answers_become_chat() {
        for bad in [
            "not json",
            r#"{"action":"admin","op":"pipeline_allow"}"#,
            r#"{"action":"pay","payees":["vinay"],"amounts":[]}"#,
            r#"{"action":"pay","payees":["vinay"],"amounts":["1"]}"#, // no payer at all
            r#"{"action":"sql"}"#,
        ] {
            assert!(matches!(reply(bad, None), Reply::Chat(_)), "{bad}");
        }
    }
}
