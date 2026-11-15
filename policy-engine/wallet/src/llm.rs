//! The pipeline's model: the local zkapi-clientd, which pays for each call anonymously
//! through zkAPI, or in dev mode only Groq (D75, D107). It turns what the user typed into one
//! JSON action, which `reply` maps onto the same `Reply` the mock produces; the engine still
//! checks everything. The model never produces admin requests: those are fixed commands
//! (`pipeline::is_command`) that never reach it. It never sees a password.
//!
//! The real pipeline (I36) replaces this.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use engine_proto::Step;
use serde_json::{Value, json};

use crate::pipeline::{Cond, Item, OPS, Read, Reply};

const GROQ_URL: &str = "https://api.groq.com/openai/v1/chat/completions";
const DEFAULT_MODEL: &str = "qwen/qwen3.8-27b";
const ZKAPI_BASE: &str = "http://127.0.0.1:8787/v1";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Dev mode only (`WALLET_MODE=dev`): it sees everything the prompt holds, under an API key.
    Groq,
    /// The local zkapi-clientd: no key, loopback only, never through a proxy.
    Zkapi,
}

#[derive(Clone, Debug)]
pub struct Backend {
    pub kind: Kind,
    url: String,
    key: Option<String>,
    pub model: String,
}

impl Backend {
    /// Access mode (the default): `LLM_BACKEND=zkapi` is the only model, the local
    /// zkapi-clientd (`ZKAPI_BASE_URL`, `ZKAPI_MODEL`); unset means no model. Dev mode
    /// (`WALLET_MODE=dev`) also allows Groq: `LLM_BACKEND=groq`, or unset with a key in
    /// `GROQ_API_KEY` or `~/.config/wallet/groq.key`. A backend that was asked for but can't be
    /// used is an error, never a quiet switch to another one (D107).
    pub fn from_env() -> Result<Option<Backend>> {
        Self::from_vars(
            |k| std::env::var(k).ok(),
            || {
                let home = std::env::var_os("HOME")?;
                let path = std::path::PathBuf::from(home).join(".config/wallet/groq.key");
                std::fs::read_to_string(path).ok()
            },
        )
    }

    fn from_vars(
        var: impl Fn(&str) -> Option<String>,
        key_file: impl Fn() -> Option<String>,
    ) -> Result<Option<Backend>> {
        let set = |k: &str| {
            var(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let dev = match set("WALLET_MODE").as_deref() {
            None | Some("access") => false,
            Some("dev") => true,
            Some(other) => bail!("WALLET_MODE={other:?} is not a mode; use access or dev"),
        };
        let groq_key = || set("GROQ_API_KEY").or_else(&key_file);
        match set("LLM_BACKEND").as_deref() {
            Some("zkapi") => Self::zkapi(set("ZKAPI_BASE_URL"), set("ZKAPI_MODEL")).map(Some),
            Some("groq") if !dev => {
                bail!("Groq is for dev mode only (WALLET_MODE=dev); use LLM_BACKEND=zkapi")
            }
            Some("groq") => Self::groq(groq_key(), set("GROQ_MODEL"))?
                .map(Some)
                .context("LLM_BACKEND=groq needs GROQ_API_KEY or ~/.config/wallet/groq.key"),
            None if dev => Self::groq(groq_key(), set("GROQ_MODEL")),
            None => Ok(None),
            Some(other) => bail!("LLM_BACKEND={other:?} is not a backend; use zkapi"),
        }
    }

    fn groq(key: Option<String>, model: Option<String>) -> Result<Option<Backend>> {
        let Some(key) = key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty()) else {
            return Ok(None);
        };
        if !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            bail!("the Groq key has characters a key can't have");
        }
        Ok(Some(Backend {
            kind: Kind::Groq,
            url: GROQ_URL.into(),
            key: Some(key),
            model: model.unwrap_or_else(|| DEFAULT_MODEL.into()),
        }))
    }

    fn zkapi(base: Option<String>, model: Option<String>) -> Result<Backend> {
        let base = base.unwrap_or_else(|| ZKAPI_BASE.into());
        let base = base.trim();
        // It goes into a quoted curl config value, so nothing that could end it.
        if base.chars().any(|c| matches!(c, '"' | '\\' | '\n' | '\r')) {
            bail!("ZKAPI_BASE_URL has characters that can't go in a curl config");
        }
        if !is_loopback(base) {
            bail!(
                "ZKAPI_BASE_URL must be the local zkapi-clientd (http://127.0.0.1, localhost or [::1]), not {base}"
            );
        }
        let model = model
            .context("LLM_BACKEND=zkapi needs ZKAPI_MODEL (a model the zkapi-clientd serves)")?;
        Ok(Backend {
            kind: Kind::Zkapi,
            url: format!("{}/chat/completions", base.trim_end_matches('/')),
            key: None,
            model: model.trim().to_string(),
        })
    }

    /// For the status bar: `zkapi <model> at <host:port>`, or the dev-mode Groq warning.
    pub fn label(&self) -> String {
        match self.kind {
            Kind::Groq => format!("DEV MODE: groq {}, not private", self.model),
            Kind::Zkapi => {
                let host = self.url.split_once("://").map_or("", |(_, r)| r);
                let host = host.split('/').next().unwrap_or(host);
                format!("zkapi {} at {host}", self.model)
            }
        }
    }

    /// Whether zkapi-clientd answers at all (any HTTP status within 3 s; no proof, no cost).
    /// Groq is never checked: dev mode reports its errors per call.
    pub fn reachable(&self) -> bool {
        if self.kind != Kind::Zkapi {
            return true;
        }
        let base = self.url.trim_end_matches("/chat/completions");
        Command::new("curl")
            .args([
                "-s",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code}",
                "--max-time",
                "3",
            ])
            .args(["--noproxy", "*", &format!("{base}/models")])
            .stdin(Stdio::null())
            .output()
            .is_ok_and(|o| {
                let code = String::from_utf8_lossy(&o.stdout);
                !code.trim().is_empty() && code.trim() != "000"
            })
    }

    /// The curl config for one call (read from stdin, so the key is never in `argv`).
    fn curl_config(&self, body: &str) -> String {
        let body = body.replace('\\', "\\\\").replace('"', "\\\"");
        let mut config = format!("url = \"{}\"\n", self.url);
        if let Some(k) = &self.key {
            config.push_str(&format!("header = \"Authorization: Bearer {k}\"\n"));
        }
        if self.kind == Kind::Zkapi {
            // A loopback call stays loopback: no HTTP(S)_PROXY may carry the prompt elsewhere.
            config.push_str("noproxy = \"*\"\n");
        }
        config.push_str(&format!(
            "header = \"Content-Type: application/json\"\ndata-binary = \"{body}\"\n"
        ));
        config
    }

    pub fn chat(&self, messages: &[Value], json: bool) -> Result<String> {
        let mut body = json!({"model": self.model, "temperature": 0, "messages": messages});
        if json {
            body["response_format"] = json!({"type": "json_object"});
        }
        let config = self.curl_config(&body.to_string());
        let mut tries = 0;
        let text = loop {
            let mut child = Command::new("curl")
                .args([
                    "-sS",
                    "--max-time",
                    "180", // the first zkAPI request includes proof generation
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
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            if out.status.success() {
                break text;
            }
            let err = String::from_utf8_lossy(&out.stderr);
            tries += 1;
            if err.contains("429") && tries < 4 {
                std::thread::sleep(std::time::Duration::from_secs(10));
                continue;
            }
            let detail: String = text.chars().take(300).collect();
            bail!("LLM call failed: {} {detail}", err.trim());
        };
        let v: Value = serde_json::from_str(&text).context("the model's reply is not JSON")?;
        v["choices"][0]["message"]["content"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| anyhow!("the model's reply has no message: {}", v["error"]))
    }
}

/// Whether `url` is `http(s)://` on this machine: host `127.0.0.1`, `localhost` or `[::1]`,
/// then an optional numeric port and a path. No user info, so `http://127.0.0.1@evil` fails.
fn is_loopback(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let (host, port) = match authority.strip_prefix('[') {
        Some(inner) => match inner.split_once(']') {
            Some((h, "")) => (h, None),
            Some((h, tail)) => match tail.strip_prefix(':') {
                Some(p) => (h, Some(p)),
                None => return false,
            },
            None => return false,
        },
        None => match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        },
    };
    let port_ok = port.is_none_or(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    port_ok
        && matches!(
            host.to_ascii_lowercase().as_str(),
            "127.0.0.1" | "localhost" | "::1"
        )
}

/// The instructions for turning a request into pipeline outputs (docs/PIPELINE-OUTPUT.md
/// section 3). `context` and `schema` are the engine's answers to `query context` (names only:
/// wallets, payees with their linked tag, tags, networks, mandate labels; never an address,
/// D108) and `query schema`, or null while pipeline reads are off.
pub fn system(context: &Value, schema: &Value, payer: Option<&str>) -> String {
    let known = |v: &Value| {
        if v.is_null() {
            "(not available: pipeline reads are off; the user can type `allow reads`)".to_string()
        } else {
            v.to_string()
        }
    };
    format!(
        r#"You are the request interpreter of a crypto wallet on an Ethereum testnet. Read the user's message and answer with exactly one JSON object: a request, {{"steps":[<request>, ...]}}, {{"plan":[<item>, ...]}}, or {{"chat":"<a short answer or a question back to the user>"}}.

Today is {today} (UTC).

How the wallet works. You write the whole answer once, from the message alone, and never see what happens next. The wallet hands each request to the policy engine, which:
- resolves wallet and payee names from the saved lists below (an address the user typed may be paid once, after a warning);
- checks each payee's per-payment and weekly caps; going over one needs the policy password, which the engine asks for itself;
- shows the user an approval card for every payment and recurring schedule, built from its own data, and sends only after the user types the wallet's keystore password;
- answers reads (status, history, insight) to the user directly; the rows never come back to you;
- adds a wallet from a keystore file the user picks on the engine's own prompt, after the policy password ("wallet"; you give only the name, never a file or a password);
- switches the network after the user confirms ("network"), and answers swap, rate, mandate, deposit and tx_control with "not supported yet" for now (still write them when asked), and pays in ETH only.
So never refuse a payment yourself over caps or balance: write it, and the engine and the user decide. A request the engine refuses doesn't stop the rest of a plan.

A request is one of these intents. Amounts are ETH as decimal strings, never wei. "payer" may be null for the default wallet.
{{"intent":"pay","payer":null,"payees":["<saved payee name or 0x address>"],"amounts":["0.01"],"tags":["<suggested tag or null>"]}}
{{"intent":"recurring","payer":null,"payees":["vinay"],"amounts":["0.01"],"starts":["YYYY-MM-DD"],"every":["day"|"week"|"month"],"counts":[4],"caps":["0.01"]}}
{{"intent":"config","changes":[<change>, ...]}}
{{"intent":"swap","payer":null,"sell":"ETH","buy":"USDC","exact":"sell"|"buy","amount":"0.1"}}
{{"intent":"mandate","payer":null,"action":"pause"|"resume"|"cancel"|"revoke","mandates":["<payee name or #id>"]}}   (no "mandates" for revoke)
{{"intent":"deposit","payer":null,"action":"fund","deposit":"0.1","gas":"0.01"}}   or   {{"intent":"deposit","payer":null,"action":"withdraw","amount":"0.1"|"all"}}
{{"intent":"tx_control","action":"speed_up"|"cancel","target":"stuck"}}
{{"intent":"network","action":"use","network":"sepolia"|"ephemery"|"hoodi","rpc":"<provider name or null>"}}
{{"intent":"wallet","action":"add","name":"<new wallet name, lowercase>"}}   (an existing keystore the user picks; the engine never creates a wallet)
{{"intent":"status","sections":["wallets","caps","mandates","deposits","pending","settings","tags","payees","requests"]}}   (leave out sections for everything)
{{"intent":"history","since":"7d"|"24h"|"2026-06-01"|null,"month":"2026-06"|null,"tags":["<tag>"],"payee":"<name or 0x address>"|null,"status":"pending"|"sent"|"reverted"|null}}
{{"intent":"insight","sql":"<one SQLite SELECT over the history tables>"}}
{{"intent":"rate","base":"ETH","quote":"USDC","amount":"1"}}
{{"intent":"request","wallet":null,"counterparty":"<saved payee name or 0x address>","amount":"0.5"}}   (asks someone to pay the user; "wallet" is where the user receives, null for the default wallet; nothing is sent)
{{"intent":"request","action":"mark_paid"|"cancel","id":3}}   (closes open payment request #3 as paid, or unpaid; the numbers are in the context's "requests")

A <change> is one of:
{{"change":"payee_add","name":"<name>","address":"0x...","tx_cap":"<ETH>"|null,"weekly_cap":"<ETH>"|null}}   (or "ens":"<name>.eth" instead of "address")
{{"change":"payee_set_cap","name":"<name>","tx_cap":"<ETH or none>","weekly_cap":"<ETH or none>"}}  (leave out a cap that doesn't change)
{{"change":"payee_remove","name":"<name>"}}
{{"change":"tag_add","name":"<name>"}}
{{"change":"tag_link","payee":"<name>","tag":"<tag>"}}   (payments to this payee get this tag by default)
{{"change":"tag_unlink","payee":"<name>"}}

Rules:
- Lists in one request line up: payees[i] gets amounts[i] (and tags[i], starts[i], ...).
- Use a payee's saved name when the user names one. Never invent an address; use one only if the user typed it.
- An ENS name the user typed (ending in .eth, like alice.eth) may stand in for an address in "payees" and in payee_add as "ens" instead of "address" (the name is then optional). The engine looks it up on Sepolia and shows the address on the card. Never write an ENS name the user didn't type.
- Tags: tags[i] is your suggestion for what payment i is for, a short lowercase name. Prefer an existing tag; you may suggest a new one, and the user confirms or changes it on the approval card. Use null when nothing is said about the purpose. Recurring requests take no tags.
- "How much / when / how many" questions are "insight". Amounts are in *_gwei columns (1 ETH = 1e9 gwei); only count rows with status 'sent' or 'confirmed' as spent unless asked otherwise. Time is unix seconds UTC: use unixepoch('now','-7 days') and the like.
- "Show / list my payments" is "history". Balances, caps and what is left of them, recurring payments, settings, tags and payees are "status" with the sections asked about.
- "Ask X to pay me", "request money from X", "invoice X" is "request": counterparty is who is asked, never who the user pays. Use "pay" only when the user sends money. "X paid me" (the user says so) is "request" with "action":"mark_paid" and X's open request's id; the engine doesn't check the chain. "Has X paid me", "my requests" is "status" with "requests".
- Recurring: starts[i] is today unless the user names a start date. "until <date>" or "for N months/weeks" sets counts[i]: the number of payments from the start through that date, counting the first. caps[i] is amounts[i] unless the user says otherwise.
- One message that asks for several things that depend on each other (add a payee, then pay them; swap, then pay) is "steps", in the order they must run. Several independent things (pay vinay, and what's my balance) are a "plan", one item each, run in order.
- If/else, "only if", "unless" and "otherwise" go in the plan as an "if" item, which can sit anywhere in it and nest:
  {{"if":{{"read":"balance","wallet":null,"op":">","value":"1"}},"then":[<item>, ...],"else":[<item>, ...]}}
  "read" is "balance" (a wallet's ETH balance; null wallet = the default), "weekly_left" with "payee" (ETH left of that payee's weekly cap), or "sql" with "sql" (the first cell of one SQLite SELECT over the history tables, e.g. what was spent on a tag this week; *_gwei cells are compared in ETH). "op" is >, >=, <, <=, == or !=; "value" is a decimal (ETH for balances, caps and *_gwei). The wallet reads the value from the engine and runs one branch; you never see the value. Leave out "else" when nothing happens otherwise. A condition you can't express with these reads goes back to the user as "chat".
- The user may attach files (an invoice, a bill); their text follows the message after "Attached file". Take the payee and amount from them when the user asks to pay "this". Never put the files in your answer.
- If something needed is missing or unclear, use "chat" to ask. Passwords, allowing reads, the batching mode, the watchdog, clearing pending payments, rotating the executor and calibrating are commands the user types themselves; tell them the command (`set password`, `allow reads`, `batch mode A|B|B.1|B.2`, `watchdog on|off`, `clear pending`). A new RPC provider's URL may hold an API key, so the user adds it themselves with `rpc add <network> <name> <url>`; `rpcs` lists the providers.

Default wallet: {}
Saved names (wallets, payees with their linked tag, existing tags, networks and their providers, recurring payments, pending count): {}
History schema: {}"#,
        payer.unwrap_or("(none yet)"),
        known(context),
        known(schema),
        today = crate::pipeline::today(),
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
    Ok(Reply::Submit(request(&v, payer)?))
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
            r#"{"intent":"request","wallet":null,"counterparty":"alice","amount":0.5}"#,
            r#"{"intent":"request","action":"cancel","id":3}"#,
            r#"{"intent":"request","action":"mark_paid","id":3}"#,
            r#"{"intent":"status","sections":["requests"]}"#,
        ] {
            let Reply::Submit(v) = reply(ok, Some("savings")) else {
                panic!("{ok}")
            };
            engine_accepts(&v);
        }
    }

    /// Calls the model for real: `cargo test -p wallet -- --ignored` with a backend set.
    #[test]
    #[ignore]
    fn live_groq_turns_a_sentence_into_a_payment() {
        let g = Backend::from_env()
            .unwrap()
            .expect("no model: set WALLET_MODE=dev and a Groq key, or LLM_BACKEND=zkapi");
        let sys =
            json!({"role": "system", "content": system(&context(), &Value::Null, Some("savings"))});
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
        let Reply::Plan(parts) = r else {
            panic!("{content}")
        };
        let [Item::Request(a), Item::Request(b)] = parts.as_slice() else {
            panic!("{content}")
        };
        assert_eq!(a["intent"], "pay", "{content}");
        assert_eq!(b["intent"], "status", "{content}");

        let (r, content) =
            ask("if my balance is above 1 eth pay vinay 0.5, otherwise pay him 0.01");
        let Reply::Plan(p) = r else {
            panic!("{content}")
        };
        let [Item::If(c)] = p.as_slice() else {
            panic!("{content}")
        };
        assert_eq!(c.read, Read::Balance("savings".into()), "{content}");
        assert_eq!((c.op.as_str(), c.value.as_str()), (">", "1"), "{content}");
        let [Item::Request(t)] = c.then.as_slice() else {
            panic!("{content}")
        };
        assert_eq!(t["amounts"], json!(["0.5"]), "{content}");

        // It knows today's date: a schedule "starting today" starts today.
        let (r, content) = ask("every week pay vinay 0.01 until the end of next month");
        let Reply::Submit(v) = r else {
            panic!("{content}")
        };
        assert_eq!(v["starts"], json!([crate::pipeline::today()]), "{content}");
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
        let Reply::Plan(parts) = reply(
            r#"{"parts":[{"intent":"pay","payees":["vinay"],"amounts":["1"]},{"intent":"status"}]}"#,
            Some("savings"),
        ) else {
            panic!()
        };
        assert_eq!(parts.len(), 2);
    }

    #[test]
    fn a_plan_folds_in_if_else() {
        let Reply::Plan(p) = reply(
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
            assert!(
                matches!(reply(bad, Some("savings")), Reply::Chat(_)),
                "{bad}"
            );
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
            assert!(matches!(reply(bad, None), Reply::Chat(_)), "{bad}");
        }
    }

    /// What `query context` answers (engine `query::context`): names only.
    fn context() -> Value {
        json!({"wallets": ["savings"], "payees": [{"name": "vinay", "tag": "rent"}],
               "tags": ["rent"], "network": "sepolia", "rpc": "publicnode",
               "networks": [{"name": "sepolia", "rpcs": ["publicnode"]}],
               "mandates": ["vinay #1: 0.01 ETH/month from savings, active"], "pending": 0})
    }

    #[test]
    fn the_model_is_told_names_never_addresses() {
        let s = system(&context(), &Value::Null, Some("savings"));
        assert!(s.contains("\"vinay\"") && s.contains("rent"), "{s}");
        // Only the prompt's own examples hold "0x": no saved address reaches the model.
        let rest = s.replace("0x address", "").replace("\"0x...\"", "");
        assert!(!rest.contains("0x"), "{rest}");
        let off = system(&Value::Null, &Value::Null, None);
        assert!(off.contains("pipeline reads are off"));
    }

    fn backend(vars: &[(&str, &str)], key_file: Option<&str>) -> Result<Option<Backend>> {
        Backend::from_vars(
            |k| {
                vars.iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            },
            || key_file.map(str::to_string),
        )
    }

    #[test]
    fn access_mode_allows_only_zkapi() {
        let z = backend(&[("LLM_BACKEND", "zkapi"), ("ZKAPI_MODEL", "m")], None)
            .unwrap()
            .unwrap();
        assert_eq!(z.kind, Kind::Zkapi);
        assert_eq!(z.url, "http://127.0.0.1:8787/v1/chat/completions");
        assert_eq!(z.label(), "zkapi m at 127.0.0.1:8787");
        // No model asked for: none, even with a Groq key around.
        let none = backend(&[("GROQ_API_KEY", "gsk_x")], Some("gsk_y")).unwrap();
        assert!(none.is_none());
        for bad in [
            vec![("LLM_BACKEND", "groq"), ("GROQ_API_KEY", "gsk_x")],
            vec![("LLM_BACKEND", "zkapi")], // no model
            vec![("LLM_BACKEND", "openai")],
            vec![("WALLET_MODE", "prod")],
        ] {
            assert!(backend(&bad, Some("gsk_y")).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn dev_mode_also_allows_groq() {
        let dev = [("WALLET_MODE", "dev")];
        let g = backend(&dev, Some("gsk_y\n")).unwrap().unwrap();
        assert_eq!((g.kind, g.key.as_deref()), (Kind::Groq, Some("gsk_y")));
        assert!(g.label().starts_with("DEV MODE"));
        assert!(backend(&dev, None).unwrap().is_none());
        let explicit = [("WALLET_MODE", "dev"), ("LLM_BACKEND", "groq")];
        assert!(backend(&explicit, None).is_err(), "asked for Groq, no key");
        let zk = [
            ("WALLET_MODE", "dev"),
            ("LLM_BACKEND", "zkapi"),
            ("ZKAPI_MODEL", "m"),
        ];
        assert_eq!(backend(&zk, Some("k")).unwrap().unwrap().kind, Kind::Zkapi);
    }

    #[test]
    fn zkapi_stays_on_this_machine() {
        for ok in [
            "http://127.0.0.1:8787/v1",
            "http://localhost:8787",
            "https://LOCALHOST/v1/",
            "http://[::1]:8787/v1",
            "http://127.0.0.1",
        ] {
            assert!(is_loopback(ok), "{ok}");
        }
        for bad in [
            "http://evil.example/v1",
            "http://127.0.0.1.evil.example/v1",
            "http://127.0.0.1@evil.example/v1",
            "http://evil.example@127.0.0.1/v1",
            "http://127.0.0.1:80x/v1",
            "http://127.0.0.1:/v1",
            "http://[::1]x/v1",
            "ftp://127.0.0.1/v1",
            "127.0.0.1:8787",
            "http://10.0.0.1:8787",
        ] {
            assert!(!is_loopback(bad), "{bad}");
        }
        let far = [
            ("LLM_BACKEND", "zkapi"),
            ("ZKAPI_MODEL", "m"),
            ("ZKAPI_BASE_URL", "https://zkapi.example/v1"),
        ];
        assert!(backend(&far, None).is_err());
        // The local call never goes through a proxy; Groq's may.
        let z = backend(&[("LLM_BACKEND", "zkapi"), ("ZKAPI_MODEL", "m")], None)
            .unwrap()
            .unwrap();
        assert!(z.curl_config("{}").contains("noproxy = \"*\""));
        let g = backend(&[("WALLET_MODE", "dev")], Some("k"))
            .unwrap()
            .unwrap();
        assert!(!g.curl_config("{}").contains("noproxy"));
        assert!(g.curl_config("{}").contains("Bearer k"));
    }
}
