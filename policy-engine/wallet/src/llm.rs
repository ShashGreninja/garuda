//! The pipeline's model, for testing (D75): Groq, or a local model behind Ollama's
//! OpenAI-compatible endpoint (`WALLET_LLM=ollama`, D113). It turns what the user typed into one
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

use crate::pipeline::{Cond, Item, OPS, Read, Reply};

const URL: &str = "https://api.groq.com/openai/v1/chat/completions";
const DEFAULT_MODEL: &str = "qwen/qwen3.8-27b";
/// Ollama's native chat endpoint on this machine, and the local model by default. Native,
/// not `/v1`: only it takes `num_ctx`, and Ollama's default window (4096 tokens) is smaller
/// than the system prompt with the history schema, which it then cuts from the start, so
/// the model never sees its instructions.
const OLLAMA_URL: &str = "http://127.0.0.1:11434/api/chat";
const OLLAMA_MODEL: &str = "qwen3.5:9b";
/// The context window asked of Ollama (`WALLET_LLM_CTX`). The prompt is about 6k tokens.
const OLLAMA_CTX: u32 = 16_384;

/// An OpenAI-compatible chat endpoint: Groq, or a local server.
#[derive(Clone)]
pub struct Llm {
    /// `groq` or `ollama`, shown in the wallet's status line.
    pub provider: &'static str,
    url: String,
    key: Option<String>,
    pub model: String,
    /// Local: turn the model's thinking off (`reasoning_effort: none`) unless
    /// `WALLET_LLM_THINK=1`. A 9B model answers in about a second without it.
    think: bool,
    /// Ollama's native `/api/chat` with this context window; `None`: the OpenAI format.
    native_ctx: Option<u32>,
}

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// It goes into a curl config line, so nothing that could end the quoted value.
fn plain(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/'))
}

impl Llm {
    /// `WALLET_LLM=ollama` (or `local`): a local model, `WALLET_LLM_MODEL` (default
    /// `qwen3.5:9b`) at `WALLET_LLM_URL` (default Ollama's). Otherwise Groq: `GROQ_API_KEY`,
    /// else `~/.config/wallet/groq.key`, and `GROQ_MODEL`. None: the wallet uses the mock.
    pub fn from_env() -> Option<Llm> {
        if matches!(env("WALLET_LLM").as_deref(), Some("ollama" | "local")) {
            let url = env("WALLET_LLM_URL").unwrap_or_else(|| OLLAMA_URL.into());
            if !(url.starts_with("https://") || engine_proto::loopback(&url)) || !plain(&url) {
                eprintln!("WALLET_LLM_URL must be https://, or http:// to 127.0.0.1 or localhost");
                return None;
            }
            let model = env("WALLET_LLM_MODEL").unwrap_or_else(|| OLLAMA_MODEL.into());
            let key = env("WALLET_LLM_KEY");
            if !plain(&model) || key.as_deref().is_some_and(|k| !plain(k)) {
                return None;
            }
            let ctx = env("WALLET_LLM_CTX")
                .and_then(|c| c.parse().ok())
                .filter(|c| (4096..=262_144).contains(c))
                .unwrap_or(OLLAMA_CTX);
            return Some(Llm {
                provider: "ollama",
                native_ctx: url.ends_with("/api/chat").then_some(ctx),
                url,
                key,
                model,
                think: env("WALLET_LLM_THINK").as_deref() == Some("1"),
            });
        }
        let key = env("GROQ_API_KEY").or_else(|| {
            let home = std::env::var_os("HOME")?;
            std::fs::read_to_string(PathBuf::from(home).join(".config/wallet/groq.key"))
                .ok()
                .map(|k| k.trim().to_string())
        })?;
        if !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            || key.is_empty()
        {
            return None;
        }
        let model = env("GROQ_MODEL").unwrap_or_else(|| DEFAULT_MODEL.into());
        Some(Llm {
            provider: "groq",
            url: URL.into(),
            key: Some(key),
            model,
            think: true,
            native_ctx: None,
        })
    }

    /// One chat completion. `json`: the reply must be a JSON object.
    /// Runs `curl` with the key in a config block on stdin, so it never shows in `ps`.
    pub fn chat(&self, messages: &[Value], json: bool) -> Result<String> {
        let body = match self.native_ctx {
            Some(ctx) => {
                let mut b = json!({"model": self.model, "messages": messages, "stream": false,
                    "options": {"temperature": 0, "num_ctx": ctx}});
                if json {
                    b["format"] = json!("json");
                }
                // Only sent to turn thinking off: a model that can't think refuses `true`.
                if !self.think {
                    b["think"] = json!(false);
                }
                b
            }
            None => {
                let mut b = json!({"model": self.model, "temperature": 0, "messages": messages});
                if json {
                    b["response_format"] = json!({"type": "json_object"});
                }
                if !self.think {
                    b["reasoning_effort"] = json!("none");
                }
                b
            }
        };
        // Inside a quoted curl config value only `\` and `"` need escaping.
        let body = body.to_string().replace('\\', "\\\\").replace('"', "\\\"");
        let auth = (self.key.as_ref()).map_or(String::new(), |k| {
            format!("header = \"Authorization: Bearer {k}\"\n")
        });
        let config = format!(
            "url = \"{}\"\n{auth}\
             header = \"Content-Type: application/json\"\ndata-binary = \"{body}\"\n",
            self.url
        );
        // A local model may still be loading into memory on the first call.
        let timeout = if self.provider == "groq" { "60" } else { "300" };
        // A 429 is Groq's per-minute token limit: wait and try again, up to three times.
        let mut tries = 0;
        let text = loop {
            let mut child = Command::new("curl")
                .args([
                    "-sS",
                    "--max-time",
                    timeout,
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
            bail!(
                "{} call failed ({}): {} {detail}",
                self.provider,
                self.model,
                err.trim()
            );
        };
        let v: Value = serde_json::from_str(&text)
            .with_context(|| format!("{}'s reply is not JSON", self.provider))?;
        if let Some(ctx) = self.native_ctx {
            // A prompt that filled the window was cut from the start: the instructions are
            // gone and the answer can't be trusted.
            if v["prompt_eval_count"]
                .as_u64()
                .is_some_and(|n| n >= ctx as u64 - 16)
            {
                bail!("the prompt filled the model's {ctx}-token context; raise WALLET_LLM_CTX");
            }
            return v["message"]["content"]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| anyhow!("ollama's reply has no message: {}", v["error"]));
        }
        v["choices"][0]["message"]["content"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| anyhow!("{}'s reply has no message: {}", self.provider, v["error"]))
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
        r#"You are the request interpreter of a crypto wallet on an Ethereum testnet. Read the user's message and answer with exactly one JSON object: a request, {{"steps":[<request>, ...]}}, {{"plan":[<item>, ...]}}, or {{"chat":"<a short answer or a question back to the user>"}}.

Today is {today} (UTC).

How the wallet works. You write the whole answer once, from the message alone, and never see what happens next. The wallet hands each request to the policy engine, which:
- resolves wallet and payee names from the saved lists below (an address the user typed may be paid once, after a warning);
- checks each payee's per-payment and weekly caps; going over one needs the policy password, which the engine asks for itself;
- shows the user an approval card for every payment and recurring schedule, built from its own data, and sends only after the user types the wallet's keystore password;
- answers reads (status, history, insight, activity) to the user directly; the rows never come back to you;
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
{{"intent":"history","direction":"out"|"in"|null,"since":"7d"|"24h"|"2026-06-01"|null,"month":"2026-06"|null,"tags":["<tag>"],"payee":"<name or 0x address>"|null,"status":"pending"|"reverted"|null,"limit":<number of rows or null>}}
{{"intent":"insight","sql":"<one SQLite SELECT over the history tables>"}}
{{"intent":"rate","base":"ETH","quote":"USDC","amount":"1"}}
{{"intent":"activity","direction":"in"|"out"|"all","counterparty":"<name or 0x address>"|null,"unsynced":true|false,"since":"7d"|"24h"|"2026-06-01"|null}}   (transfers on the chain itself, from the Ephemery indexer, for all the user's wallets; add "wallets":["<saved wallet name>"] only when the user names a wallet; "since" only when the user names a time, else null)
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
- Never ask the user to confirm a payment, a schedule or a change: the engine shows a card for that. Use "chat" only when something needed is missing.

Reads: pick the intent by what the user wants back.
- A LIST of transactions or payments ("show", "list", "display", "what are my last N transactions", "my expenses", "money I received", "payments to X") is "history", never "insight": "show me what I received from X" is a list too. "direction": "out" for spending, expenses, expenditure, payments made, sent, outgoing; "in" for received, incoming, credited, paid to me; leave it out for transactions in general. "limit": N only for "last N" ("the last transaction" = 1); leave it out for "recent" or "all". "payee": the name or address for "to / from / with X". "since": "3d" for "the last 3 days", "7d" for "this week", "24h" for "today"; "month": "YYYY-MM" for a calendar month. "tags": ["rent"] for "on rent". "status" only for pending or reverted (failed). A list that needs a filter history lacks (an amount, a ranking) is "insight" returning time, counterparty, amount_gwei and tx_hash.
- A NUMBER, a name or a time (how much, how many, total, average, biggest, smallest, when, who / which the most) is "insight": one SQLite SELECT, normally over the view all_transfers.
- "Has X paid me", "did X send me anything", "transactions missing from my history", "check the chain" is "activity" ("missing" / "not synced" / "not recorded" = "unsynced": true). It works on Ephemery only; write it anyway and the engine says so.
- Balances, caps and what is left of them, recurring payments, settings, tags, payees and payment requests are "status" with the sections asked about.
The view all_transfers has one row per transfer of the user's wallets, from this wallet and from any other app: direction 'out' (spent, sent, paid) or 'in' (received); counterparty (the saved name, else the address: use it to name or group the other side); counterparty_name; counterparty_address; asset ('ETH' or a token symbol); amount_gwei (1 ETH = 1000000000 gwei); at (Unix seconds, UTC); status ('sent' or 'confirmed' = money moved); tag (this wallet's payments only, else NULL); tx_hash; wallet_name. Use transactions only for gas (gas_cost_wei) and caps.
Rules for "insight" SQL:
- Money: always filter direction, seen from the user's side: 'out' for what the user spent, paid or sent (also "what X got from me"), 'in' for what the user received, got or earned (also "what X sent me"), asset = 'ETH' and status IN ('sent','confirmed'). Name every amount column *_gwei (sum(amount_gwei) AS spent_gwei) or *_wei, never divide: the wallet shows them in ETH.
- Time: at is Unix seconds, so compare it with unixepoch(...), never with datetime(), date() or a date string: at >= unixepoch('now','-7 days'); today: at >= unixepoch('now','start of day'); this month: at >= unixepoch('now','start of month'); November: at >= unixepoch('2026-11-01') AND at < unixepoch('2026-12-01'). Show a time as datetime(at,'unixepoch').
- "How many" is count(*), never a sum. Name or group the other side by counterparty, never by counterparty_name (NULL for an address that isn't saved); "a saved payee" adds counterparty_name IS NOT NULL.
- "Last N" or "most recent": choose those rows in a subquery, then add them up. "The last transaction" or "the last transactions" with no number means the most recent one (LIMIT 1). ORDER BY and LIMIT on the sum itself do nothing (the sum is one row) and give the all-time total.
- Use only tables and columns that appear in the history schema, exactly as spelled there.
Examples (user -> answer):
how much did I spend in the last transactions -> {{"intent":"insight","sql":"SELECT coalesce(sum(amount_gwei),0) AS spent_gwei FROM (SELECT amount_gwei FROM all_transfers WHERE direction='out' AND asset='ETH' AND status IN ('sent','confirmed') ORDER BY at DESC LIMIT 1)"}}
how much did I spend in my last 3 transactions -> {{"intent":"insight","sql":"SELECT coalesce(sum(amount_gwei),0) AS spent_gwei FROM (SELECT amount_gwei FROM all_transfers WHERE direction='out' AND asset='ETH' AND status IN ('sent','confirmed') ORDER BY at DESC LIMIT 3)"}}
how much was my last payment -> {{"intent":"insight","sql":"SELECT amount_gwei, counterparty, datetime(at,'unixepoch') AS time FROM all_transfers WHERE direction='out' AND status IN ('sent','confirmed') ORDER BY at DESC LIMIT 1"}}
how much did I spend this week -> {{"intent":"insight","sql":"SELECT coalesce(sum(amount_gwei),0) AS spent_gwei FROM all_transfers WHERE direction='out' AND asset='ETH' AND status IN ('sent','confirmed') AND at >= unixepoch('now','-7 days')"}}
how much has rahul sent me -> {{"intent":"insight","sql":"SELECT coalesce(sum(amount_gwei),0) AS received_gwei FROM all_transfers WHERE direction='in' AND asset='ETH' AND status IN ('sent','confirmed') AND counterparty='rahul'"}}
how much has parth received from me -> {{"intent":"insight","sql":"SELECT coalesce(sum(amount_gwei),0) AS sent_gwei FROM all_transfers WHERE direction='out' AND asset='ETH' AND status IN ('sent','confirmed') AND counterparty='parth'"}}
how much did I spend on rent -> {{"intent":"insight","sql":"SELECT coalesce(sum(amount_gwei),0) AS spent_gwei FROM all_transfers WHERE direction='out' AND status IN ('sent','confirmed') AND tag='rent'"}}
who did I pay the most -> {{"intent":"insight","sql":"SELECT counterparty, sum(amount_gwei) AS sent_gwei FROM all_transfers WHERE direction='out' AND asset='ETH' AND status IN ('sent','confirmed') GROUP BY counterparty ORDER BY sent_gwei DESC LIMIT 1"}}
how many transactions do I have -> {{"intent":"insight","sql":"SELECT count(*) AS transactions FROM all_transfers WHERE status IN ('sent','confirmed')"}}
how many payments did I receive -> {{"intent":"insight","sql":"SELECT count(*) AS received FROM all_transfers WHERE direction='in' AND status IN ('sent','confirmed')"}}
when did I last pay rahul -> {{"intent":"insight","sql":"SELECT datetime(max(at),'unixepoch') AS last_paid FROM all_transfers WHERE direction='out' AND status IN ('sent','confirmed') AND counterparty='rahul'"}}
how much gas have I paid -> {{"intent":"insight","sql":"SELECT coalesce(sum(CAST(gas_cost_wei AS INTEGER)),0) AS gas_wei FROM transactions WHERE gas_cost_wei IS NOT NULL"}}
list my expenses -> {{"intent":"history","direction":"out"}}
show the money I received this week -> {{"intent":"history","direction":"in","since":"7d"}}
what are my last 2 transactions -> {{"intent":"history","limit":2}}
show my payments to rahul -> {{"intent":"history","direction":"out","payee":"rahul"}}
show me what kabir has sent me -> {{"intent":"history","direction":"in","payee":"kabir"}}
show me my last transaction -> {{"intent":"history","limit":1}}
what was my last incoming transaction -> {{"intent":"history","direction":"in","limit":1}}
show payments above 1 ETH -> {{"intent":"insight","sql":"SELECT datetime(at,'unixepoch') AS time, counterparty, amount_gwei, tx_hash FROM all_transfers WHERE direction='out' AND asset='ETH' AND status IN ('sent','confirmed') AND amount_gwei > 1000000000 ORDER BY at DESC"}}
do I have any recurring payments -> {{"intent":"status","sections":["mandates"]}}
pay kabir 0.01 every week for 4 weeks -> {{"intent":"recurring","payer":null,"payees":["kabir"],"amounts":["0.01"],"starts":["{today}"],"every":["week"],"counts":[4],"caps":["0.01"]}}
has kabir paid me -> {{"intent":"activity","direction":"in","counterparty":"kabir"}}

More rules:
- "Ask X to pay me", "request money from X", "invoice X" is "request": counterparty is who is asked, never who the user pays. Use "pay" only when the user sends money. "X paid me" (the user says so) is "request" with "action":"mark_paid" and X's open request's id; the engine doesn't check the chain. "My requests" is "status" with "requests". "Has X paid me" / "did X pay me" is "activity" with direction "in" and counterparty X: the engine also says which open request a payment fits; "how much has X paid me" is "insight".
- Recurring: starts[i] is today unless the user names a start date. "until <date>" or "for N months/weeks" sets counts[i]: the number of payments from the start through that date, counting the first. caps[i] is amounts[i] unless the user says otherwise.
- One message that asks for several things that depend on each other (add a payee, then pay them; swap, then pay) is "steps", in the order they must run. Several independent things (pay vinay, and what's my balance) are a "plan", one item each, run in order.
- If/else, "only if", "unless" and "otherwise" go in the plan as an "if" item, which can sit anywhere in it and nest:
  {{"if":{{"read":"balance","wallet":null,"op":">","value":"1"}},"then":[<item>, ...],"else":[<item>, ...]}}
  "read" is "balance" (a wallet's ETH balance; null wallet = the default), "weekly_left" with "payee" (ETH left of that payee's weekly cap), or "sql" with "sql" (the first cell of one SQLite SELECT over the history tables, e.g. what was spent on a tag this week; *_gwei cells are compared in ETH). "op" is >, >=, <, <=, == or !=; "value" is a decimal (ETH for balances, caps and *_gwei). The wallet reads the value from the engine and runs one branch; you never see the value. Leave out "else" when nothing happens otherwise. A condition you can't express with these reads goes back to the user as "chat".
- The user may attach files (an invoice, a bill); their text follows the message after "Attached file". Take the payee and amount from them when the user asks to pay "this". Never put the files in your answer.
- If something needed is missing or unclear, use "chat" to ask. Passwords, allowing reads, the batching mode, the watchdog, clearing pending payments, rotating the executor and calibrating are commands the user types themselves; tell them the command (`set password`, `allow reads`, `batch mode A|B|B.1|B.2`, `watchdog on|off`, `clear pending`). A new RPC provider's URL may hold an API key, so the user adds it themselves with `rpc add <network> <name> <url>`; `rpcs` lists the providers.

Default wallet: {}
Saved wallets and payees: {}
Existing tags: {}
History schema: {}"#,
        payer.unwrap_or("(none yet)"),
        known(directory),
        known(tags),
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
        let text = text.as_str().unwrap_or_default();
        // A small model sometimes writes the request inside its chat line ("use status: {...}").
        // That is the answer, in the wrong place; it goes to the engine like any other. Only a
        // read: a pay, recurring or config there may be a question ("did you mean {...}?"),
        // and the user must see it rather than get an approval card they didn't ask for.
        if let Some(inner) = embedded_request(text)
            && matches!(
                inner["intent"].as_str(),
                Some("status" | "history" | "insight" | "rate" | "activity")
            )
            && let Ok(r) = request(&inner, payer)
        {
            return Ok(Reply::Submit(r));
        }
        return Ok(Reply::Chat(text.to_string()));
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

/// The first `{"intent": ...}` object written inside a chat line, if it parses.
fn embedded_request(text: &str) -> Option<Value> {
    let start = text.find("{\"intent\"")?;
    let mut depth = 0;
    for (i, c) in text[start..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return serde_json::from_str(&text[start..=start + i]).ok();
                }
            }
            _ => {}
        }
    }
    None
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
                "sql" => Read::Sql(fix_sql(field("sql")?)),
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

/// Read intents a model may name as the only key of its answer.
const READS: &[&str] = &["status", "history", "insight", "activity"];

/// Intents that name the paying wallet: the default one fills a null `payer`.
const PAYER_INTENTS: &[&str] = &["pay", "recurring", "swap", "mandate", "deposit"];

/// One request as the model wrote it, with the default wallet filled in, null fields left
/// out (the engine reads an absent field, not a null one) and numeric amounts made strings.
/// Everything else is the engine's to check.
fn request(v: &Value, payer: Option<&str>) -> Result<Value> {
    let mut r = v.clone();
    let o = r.as_object_mut().context("a request is a JSON object")?;
    // A small model sometimes names the intent as the only key: `{"status": ["requests"]}`
    // or `{"history": {"limit": 2}}`.
    if !o.contains_key("intent")
        && o.len() == 1
        && let Some((k, inner)) = o.iter().next().map(|(k, v)| (k.clone(), v.clone()))
        && READS.contains(&k.as_str())
    {
        o.clear();
        o.insert("intent".into(), json!(k));
        match inner {
            Value::Object(fields) => o.extend(fields),
            Value::Array(sections) if k == "status" => {
                o.insert("sections".into(), Value::Array(sections));
            }
            _ => {}
        }
    }
    let intent = o
        .get("intent")
        .and_then(Value::as_str)
        .context("no intent")?
        .to_string();
    o.retain(|_, x| !x.is_null());
    // "My sent payments" means the ones going out, not the engine's `sent` (broadcast, not yet
    // confirmed) status, which would leave out every confirmed payment and all of the chain's.
    if intent == "history" && o.get("status").and_then(Value::as_str) == Some("sent") {
        o.remove("status");
        o.entry("direction").or_insert(json!("out"));
    }
    // A small model writes `"wallets": [null]` for "my wallet": that is every wallet.
    if let Some(Value::Array(w)) = o.get_mut("wallets") {
        w.retain(|x| !x.is_null());
        if w.is_empty() {
            o.remove("wallets");
        }
    }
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
    if intent == "insight"
        && let Some(sql) = o.get("sql").and_then(Value::as_str)
    {
        let fixed = fix_sql(sql);
        o.insert("sql".into(), json!(fixed));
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

/// The model's SQL with two mistakes put right (`engine_proto::sql`): a time column compared
/// with text is compared with Unix seconds, and "the sum of my last N" (an aggregate over
/// `ORDER BY ... LIMIT n`, which sums every row) chooses the rows in a subquery. A stray `}`
/// or `;` the model left at the end goes too. The engine refuses both mistakes, so a shape
/// that can't be rewritten is sent as it is and the refusal brings the model one retry.
pub fn fix_sql(sql: &str) -> String {
    let mut sql = sql
        .trim()
        .trim_end_matches(['}', ';', ' ', '\n'])
        .to_string();
    if let Some(r) = engine_proto::sql::text_time(&sql) {
        sql = r;
    }
    if let Some(r) = engine_proto::sql::aggregate_limit(&sql).and_then(|f| f.rewrite) {
        sql = r;
    }
    sql
}

/// The user's words again, after the engine refused the model's read: `what` names the
/// model's own SQL or request, `why` is the engine's error (it names only that SQL's columns or
/// the request's fields, never a row).
pub fn retry_prompt(question: &str, what: &str, why: &str) -> String {
    format!(
        "{question}\n\n({what} was refused: {why}. Use only the intents and fields listed above, and in SQL only tables and columns listed in the history schema. A list of transactions is a \"history\" request.)"
    )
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

    #[test]
    fn plain_http_only_to_this_machine() {
        assert!(engine_proto::loopback(
            "http://127.0.0.1:11434/v1/chat/completions"
        ));
        assert!(engine_proto::loopback(
            "http://localhost:11434/v1/chat/completions"
        ));
        assert!(engine_proto::loopback("http://[::1]:11434/v1"));
        assert!(!engine_proto::loopback("http://localhost.evil.example/v1"));
        assert!(!engine_proto::loopback("http://10.0.0.5:11434/v1"));
        assert!(!engine_proto::loopback(
            "http://127.0.0.1:11434.evil.example/"
        ));
        assert!(!engine_proto::loopback(
            "https://api.groq.com/openai/v1/chat/completions"
        ));
        assert!(!plain("http://127.0.0.1@evil/\"x"));
    }

    /// Calls the model for real: `cargo test -p wallet -- --ignored` with a Groq key set,
    /// or with `WALLET_LLM=ollama` for the local one.
    #[test]
    #[ignore]
    fn live_groq_turns_a_sentence_into_a_payment() {
        let g = Llm::from_env().expect("no model: set GROQ_API_KEY or WALLET_LLM=ollama");
        eprintln!("model: {} {}", g.provider, g.model);
        let dir = json!({"payers": [{"name": "savings", "address": "0x0000000000000000000000000000000000000001"}],
                         "payees": [{"name": "vinay", "address": "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"}]});
        // The real history schema, as the wallet sends it: most of the prompt's length.
        let tmp = std::env::temp_dir().join(format!("wallet-live-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        policy_engine::storage::Writer::open(&tmp.join("history.db")).unwrap();
        std::fs::write(tmp.join("store.json"), r#"{"pipelineReads": true}"#).unwrap();
        let schema = policy_engine::query::answer(
            &engine_proto::Query::Schema,
            &tmp.join("store.json"),
            &tmp.join("history.db"),
            0,
        )
        .unwrap();
        let sys = json!({"role": "system", "content": system(&dir, &schema, &json!(["rent", "food"]), Some("savings"))});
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
        let (Reply::Submit(h), content3) = ask("i just want the recent two transactions") else {
            panic!()
        };
        assert_eq!(h["intent"], "history", "{content3}");
        assert_eq!(h["limit"], 2, "{content3}");
        engine_accepts(&h);
        // Its SQL must run on the real schema (the sandbox refuses unknown columns).
        let (Reply::Submit(q), content4) = ask("who have I sent the most ETH to?") else {
            panic!()
        };
        assert_eq!(q["intent"], "insight", "{content4}");
        policy_engine::query::answer(
            &engine_proto::Query::Sql {
                sql: q["sql"].as_str().unwrap().into(),
            },
            &tmp.join("store.json"),
            &tmp.join("history.db"),
            0,
        )
        .unwrap_or_else(|e| panic!("{e:#}: {content4}"));
        let (Reply::Submit(h5), c5) = ask("i want to know my last 5 transactions") else {
            panic!()
        };
        assert_eq!(
            (h5["intent"].as_str(), h5["limit"].as_u64()),
            (Some("history"), Some(5)),
            "{c5}"
        );
        // Totals cover every transfer of the user's addresses, not only this wallet's.
        for text in [
            "how much ETH have I received in total?",
            "how much did i spent",
            "what is the total number of transactions done",
        ] {
            let (Reply::Submit(q), c6) = ask(text) else {
                panic!("{text}")
            };
            assert_eq!(q["intent"], "insight", "{text}: {c6}");
            assert!(
                q["sql"].as_str().unwrap().contains("all_transfers"),
                "{text}: {c6}"
            );
            policy_engine::query::answer(
                &engine_proto::Query::Sql {
                    sql: q["sql"].as_str().unwrap().into(),
                },
                &tmp.join("store.json"),
                &tmp.join("history.db"),
                0,
            )
            .unwrap_or_else(|e| panic!("{e:#}: {c6}"));
            eprintln!("{text}: {}", q["sql"]);
        }
        let _ = std::fs::remove_dir_all(&tmp);
        let (Reply::Submit(c), content2) = ask("set weekly limit of vinay to 10 ETH") else {
            panic!()
        };
        assert_eq!(c["intent"], "config", "{content2}");
        assert_eq!(c["changes"][0]["change"], "payee_set_cap", "{content2}");
        engine_accepts(&c);
        assert_eq!(v["payees"], json!(["vinay"]), "{content}");
        assert_eq!(v["amounts"], json!(["0.01"]), "{content}");

        // Transfers the chain saw that the history lacks: the `activity` read.
        let (r, content) = ask("show me money I received that isn't in my history");
        let Reply::Submit(v) = r else { panic!() };
        assert_eq!(v["intent"], "activity", "{content}");
        assert_eq!(v["direction"], "in", "{content}");
        assert_eq!(v["unsynced"], true, "{content}");
        engine_accepts(&v);
        let (r, content) = ask("did vinay pay me in the last 7 days?");
        let Reply::Submit(v) = r else { panic!() };
        assert_eq!(v["intent"], "activity", "{content}");
        assert_eq!(v["counterparty"], "vinay", "{content}");
        engine_accepts(&v);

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

    /// The answers the local model gave wrong in the bug report and the eval, as the wallet
    /// now sends them.
    #[test]
    fn model_slips_are_put_right_before_the_engine_sees_them() {
        let submit = |content: &str| match reply(content, Some("savings")) {
            Reply::Submit(v) => v,
            other => panic!("{content}: {other:?}"),
        };
        // "How much did I spend in the last 2 transactions": the sum over a LIMIT.
        let v = submit(
            r#"{"intent":"insight","sql":"SELECT coalesce(sum(amount_gwei), 0) AS spent_gwei FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT 2"}"#,
        );
        assert_eq!(
            v["sql"],
            "SELECT coalesce(sum(amount_gwei), 0) AS spent_gwei FROM (SELECT * FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT 2) AS all_transfers"
        );
        // A time column compared with text, and a stray brace at the end.
        let v = submit(
            r#"{"intent":"insight","sql":"SELECT count(*) FROM all_transfers WHERE at >= datetime('now','-7 days')}"}"#,
        );
        assert_eq!(
            v["sql"],
            "SELECT count(*) FROM all_transfers WHERE at >= unixepoch('now','-7 days')"
        );
        engine_accepts(&v);
        // The intent as the only key.
        assert_eq!(
            submit(r#"{"status":["requests"]}"#),
            json!({"intent": "status", "sections": ["requests"]})
        );
        assert_eq!(
            submit(r#"{"history":{"limit":2}}"#),
            json!({"intent": "history", "limit": 2})
        );
        // "My sent payments" are the outgoing ones, not the engine's unconfirmed status.
        let v = submit(r#"{"intent":"history","status":"sent","payee":"rahul"}"#);
        assert_eq!(
            v,
            json!({"intent": "history", "direction": "out", "payee": "rahul"})
        );
        engine_accepts(&v);
        // A request written inside the chat line.
        assert_eq!(
            submit(
                r#"{"chat":"To see them use status: {\"intent\":\"status\",\"sections\":[\"mandates\"]}"}"#
            ),
            json!({"intent": "status", "sections": ["mandates"]})
        );
        // A real question back stays a question.
        assert!(matches!(
            reply(r#"{"chat":"How much should I send?"}"#, None),
            Reply::Chat(_)
        ));
        // A payment inside a chat line may be a question: it stays one.
        assert!(matches!(
            reply(
                r#"{"chat":"Did you mean {\"intent\":\"pay\",\"payees\":[\"vinay\"],\"amounts\":[\"5\"]}?"}"#,
                None
            ),
            Reply::Chat(_)
        ));
        // The bug report's list of expenditure, which the engine now takes.
        engine_accepts(&json!({"intent": "history", "direction": "out"}));
    }

    #[test]
    fn null_wallets_mean_every_wallet() {
        let Reply::Submit(v) = reply(
            r#"{"intent":"activity","wallets":[null],"direction":"in","since":null}"#,
            Some("savings"),
        ) else {
            panic!()
        };
        assert_eq!(v, json!({"intent": "activity", "direction": "in"}));
        engine_accepts(&v);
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
