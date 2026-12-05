//! The `/` command parser. `interpret` turns a `/` command into one thing to do with fixed
//! rules. Words without `/` never come here: they go to the pipeline child (D137; `helper.rs`,
//! reference/PIPELINE-STDIO.md), whose replies take the same shapes (`reply.rs`).
//!
//! What the engine answers never comes back here: query rows go to the user only.

use engine_proto::{LogFormat, MAX_LOG_ROWS, Query, Step};
use serde_json::{Value, json};

#[derive(Debug, PartialEq)]
pub enum Reply {
    /// Something to tell the user: from the mock, a hint on what to say instead.
    Chat(String),
    /// The mock didn't understand it at all.
    Unknown,
    /// A `table::table` text (help), drawn as a table.
    Table(String),
    /// A pipeline output for the engine: any intent (reference/PIPELINE-OUTPUT.md section 3).
    Submit(Value),
    /// Several pipeline outputs from one prompt that depend on each other, run in order by
    /// the engine under one lock.
    Sequence(Vec<Step>),
    /// The prompt's plan: independent requests sent one after another (one `submit` each,
    /// sharing meta 200, the prompt's id), and conditions that pick which ones go.
    Plan(Vec<Item>),
    Query(Query),
    /// Add a wallet from a Foundry keystore file (the wallet reads the file).
    AddWallet {
        name: String,
        path: String,
    },
    /// List the pinned networks and their RPC providers (from a fresh `ready`).
    Networks,
    /// The model asked to change a preference: the Preferences card opens with the value
    /// picked, and the user applies it there (D129). Never sent to the engine.
    Pref {
        name: String,
        value: String,
    },
    /// The model refused: the request tried to get around the wallet's rules. Its reason
    /// is shown as a security warning and counts as a strike (`guard::Strikes`).
    Blocked(String),
    /// A form the parser still has but `/help` doesn't list (`stale`, D138): never run.
    Stale,
}

/// What a stale form gets instead of running.
pub const STALE: &str = "That command isn't available. Use /help for all the available commands.";

/// Forms the parser once accepted that `/help` doesn't list (D138). Their code stays in
/// `one()` and `interpret()`, but they are never run, with or without `/`, and never go to a
/// model: only the commands in `/help` are live.
fn stale(text: &str, w: &[&str]) -> bool {
    text.trim_start().starts_with('{')
        || (w.first() == Some(&"pay") && w.contains(&"from"))
        || (w.first() == Some(&"resume") && w.contains(&"missed"))
        || matches!(
            w,
            ["send", ..]
                | ["ask", _, "for", ..]
                | ["swap", ..]
                | ["every", "day" | "week" | "month", "pay", ..]
                | ["revoke", "mandates", ..]
                | ["rotate", "executor", ..]
                | ["set", _, "weekly", "cap", ..]
                | ["speed", "up"]
                | ["cancel"]
                | ["networks"]
                | ["status", _, ..]
                | ["recent" | "context" | "limits" | "payees" | "wallets" | "directory"]
                | ["responses", ..]
        )
}

/// One item of a plan.
#[derive(Debug, PartialEq, Clone)]
pub enum Item {
    Request(Value),
    /// An if/else the plan folds in. The wallet, standing in for the pipeline's interpreter,
    /// reads the value from the engine and runs one branch; the value never goes back to the
    /// model (CaMeL: the plan is written once, from the prompt alone).
    If(Box<Cond>),
}

#[derive(Debug, PartialEq, Clone)]
pub struct Cond {
    pub read: Read,
    /// `>`, `>=`, `<`, `<=`, `==` or `!=`.
    pub op: String,
    /// An exact decimal (ETH for balances and caps).
    pub value: String,
    pub then: Vec<Item>,
    pub otherwise: Vec<Item>,
}

/// The value a condition compares, read through the engine.
#[derive(Debug, PartialEq, Clone)]
pub enum Read {
    /// A wallet's balance in ETH.
    Balance(String),
    /// What is left of a payee's weekly cap, in ETH.
    WeeklyLeft(String),
    /// The first cell of an insight query (`*_gwei` columns read in ETH).
    Sql(String),
}

pub const OPS: &[&str] = &[">", ">=", "<", "<=", "==", "!="];

impl Read {
    /// The read intent the engine answers.
    pub fn request(&self) -> Value {
        match self {
            Read::Balance(_) => json!({"intent": "status", "sections": ["wallets"]}),
            Read::WeeklyLeft(p) => json!({"intent": "status", "sections": ["caps"], "payees": [p]}),
            Read::Sql(sql) => json!({"intent": "insight", "sql": engine_proto::sql::repair(sql)}),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Read::Balance(w) => format!("{w}'s balance"),
            Read::WeeklyLeft(p) => format!("{p}'s weekly cap left"),
            Read::Sql(sql) => format!("the query {sql}"),
        }
    }

    /// The value from the engine's answer, or why there is none.
    pub fn value(&self, data: &Value) -> Result<String, String> {
        let s = |v: &Value| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        match self {
            Read::Balance(w) => (data["wallets"].as_array().into_iter().flatten())
                .find(|x| x["name"] == w.as_str())
                .ok_or(format!("no wallet called {w}"))
                .and_then(|x| s(&x["balance_eth"]).ok_or("the balance couldn't be read".into())),
            Read::WeeklyLeft(p) => s(&data["caps"]["payees"][0]["weekly_left_eth"])
                .ok_or(format!("{p} has no weekly cap")),
            Read::Sql(_) => {
                let gwei = data["columns"][0]
                    .as_str()
                    .is_some_and(|c| c.ends_with("_gwei"));
                match &data["rows"][0][0] {
                    Value::Number(n) if gwei => n
                        .as_i64()
                        .map(|g| {
                            format!(
                                "{}.{:09}",
                                g.div_euclid(1_000_000_000),
                                g.rem_euclid(1_000_000_000)
                            )
                        })
                        .ok_or("not a whole number of gwei".into()),
                    v => s(v).ok_or("the query gave no value".into()),
                }
            }
        }
    }
}

impl Cond {
    /// Whether `got` passes, compared exactly as decimals.
    pub fn holds(&self, got: &str) -> Result<bool, String> {
        let (Some(a), Some(b)) = (decimal(got), decimal(&self.value)) else {
            return Err(format!("can't compare {got} with {}", self.value));
        };
        Ok(match self.op.as_str() {
            ">" => a > b,
            ">=" => a >= b,
            "<" => a < b,
            "<=" => a <= b,
            "==" => a == b,
            "!=" => a != b,
            op => return Err(format!("unknown comparison {op}")),
        })
    }
}

/// An exact decimal with up to 18 places, scaled by 1e18.
pub fn decimal(s: &str) -> Option<i128> {
    let s = s.trim();
    let (neg, s) = s.strip_prefix('-').map_or((false, s), |r| (true, r));
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    if frac.len() > 18
        || int.is_empty() && frac.is_empty()
        || !int.chars().chain(frac.chars()).all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let v: i128 = format!("{int}{frac:0<18}").parse().ok()?;
    Some(if neg { -v } else { v })
}

/// `help`: a topic, what it covers, and its commands with what each does. `help` alone shows
/// the topics; `help <topic>` shows one. Brackets mark what can be left out.
/// A help topic: its name, what it covers, and (command, what it does) rows.
pub type Topic = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);

pub const TOPICS: &[Topic] = &[
    (
        "pay",
        "send or request payments",
        &[
            ("/pay vinay 0.01 [tag rent]", "send ETH"),
            ("/pay vinay 0.01 and rahul 0.02", "send to several payees"),
            ("/pay alice.eth 0.01", "send to an ENS name on Sepolia"),
            (
                "/pay kabir 20 usdt [tag food]",
                "send USDC or USDT on Sepolia or Anvil",
            ),
            (
                "/request 0.5 from alice [into savings]",
                "create a payment request",
            ),
            ("/request 20 usdt from alice", "request USDC or USDT"),
            ("/requests", "list payment requests"),
            ("/mark request 3 paid", "mark an open request as paid"),
            ("/cancel request 3", "cancel an open request"),
            (
                "/add payee rahul 0x… tx cap 5 eth 500 usdc 500 usdt; pay rahul 2",
                "run dependent steps with ; or then",
            ),
        ],
    ),
    (
        "recurring",
        "schedules, mandates and deposits",
        &[
            (
                "/recurring every week pay vinay 0.01 4 times",
                "create a schedule",
            ),
            (
                "/recurring every 3 days pay vinay 0.01 4 times [start 2026-12-01] [from savings]",
                "set the start date and paying wallet",
            ),
            (
                "/recurring every week pay vinay 0.01 4 times by deposit [deposit 4] [align 3] [skip missed]",
                "pay from a deposit, with optional reserve and timing settings",
            ),
            ("/mandates", "list schedules and their IDs"),
            ("/pause mandate 3", "pause a schedule"),
            ("/resume mandate 3", "resume a schedule"),
            ("/cancel mandate 3", "cancel a schedule"),
            (
                "/fund deposit 0.1 [gas 0.01] [from savings]",
                "top up a deposit and optionally its gas",
            ),
            ("/fund gas 0.01 [from savings]", "top up the executor's gas"),
            (
                "/withdraw [0.1|all] [and gas] [from savings]",
                "withdraw from a deposit; the default amount is all",
            ),
        ],
    ),
    (
        "contacts",
        "contacts, spending caps and tags",
        &[
            (
                "/contacts [--all|-a|--a]",
                "list contacts, with an option to include retired ones",
            ),
            ("/caps", "show spending caps and the amount left this week"),
            ("/tags", "list tags and their usage"),
            (
                "/add payee vinay 0x… [weekly cap 0.5 eth 500 usdc 500 usdt]",
                "save a payee with optional caps",
            ),
            (
                "/set vinay tx cap 0.1 eth 100 usdc 100 usdt",
                "set per-payment caps in all three assets",
            ),
            (
                "/set vinay tx cap none",
                "remove the per-payment caps in all three assets",
            ),
            ("/remove payee vinay", "retire a payee"),
            ("/add tag rent", "create a tag"),
            ("/remove tag rent", "remove a tag"),
            ("/link rahul to rent", "set a payee's default tag"),
            ("/unlink rahul", "remove a payee's default tag"),
        ],
    ),
    (
        "history",
        "payments, spending and transaction controls",
        &[
            (
                "/history [5] [7d|2026-06|2026-06-01] [tag rent] [to vinay]",
                "show past payments",
            ),
            ("/how much did I spend this week", "show total ETH spending"),
            ("/tx 0x…", "show one payment and its receipt"),
            (
                "/export [history] [5] [7d] [tag rent] [to vinay] [csv|json]",
                "save history to ~/wallet-exports",
            ),
            (
                "/activity [in|out] [new] [wallet savings] [with rahul] [since 7d] [last 20]",
                "show transfers seen by the Ephemery indexer",
            ),
            ("/incoming [last 20]", "show incoming activity on Ephemery"),
            ("/inbound [last 20]", "alias for /incoming"),
            ("/pending", "show payments still pending"),
            ("/clear pending", "reconcile pending records with the chain"),
            ("/speed up 0x…", "speed up a stuck payment"),
            ("/cancel 0x…", "cancel a stuck payment"),
        ],
    ),
    (
        "status",
        "balances and wallet status",
        &[
            ("/balance", "show balances for the saved wallets"),
            (
                "/rate USDT USDC [amount]",
                "show a market reference conversion",
            ),
            ("/policy", "show the spending rules and policy hash"),
            (
                "/status",
                "show wallet, contacts, settings and payment status",
            ),
            (
                "/chart",
                "show spending charts when pipeline reads are enabled",
            ),
            ("/charts", "alias for /chart"),
        ],
    ),
    (
        "settings",
        "wallets, network and preferences",
        &[
            (
                "/add wallet savings [~/.foundry/keystores/savings]",
                "add a Foundry keystore wallet",
            ),
            ("/wallet", "pick the default wallet for this session"),
            (
                "/add ledger cold",
                "add your Ledger's first account as a wallet",
            ),
            (
                "/lock wallet savings",
                "stop all signing for it, scheduled payments too",
            ),
            ("/unlock wallet savings", "sign again (policy password)"),
            (
                "/move out of savings",
                "send everything in a locked wallet to another of yours",
            ),
            (
                "/use wallet [travel]",
                "pick the default wallet or select it by name",
            ),
            (
                "/network sepolia|ephemery|hoodi|anvil",
                "switch between pinned networks",
            ),
            ("/rpcs", "list RPC providers"),
            ("/rpc add <network> <name> <url>", "add an RPC provider"),
            (
                "/rpc use <name>",
                "use an RPC provider on the active network",
            ),
            (
                "/rpc remove <name>",
                "remove an RPC provider on the active network",
            ),
            (
                "/calibrate",
                "measure gas on a local fork of the active network",
            ),
            (
                "/batch mode A|B|B.1|B.2|ask",
                "set the default batching mode",
            ),
            (
                "/recurring method 7702|batch_payer|ask",
                "set the default recurring method",
            ),
            ("/set password", "change the policy password"),
            (
                "/set wallet savings weekly limit 1 eth 1000 usdc 1000 usdt",
                "set the wallet's weekly limit across all payees",
            ),
            (
                "/set wallet savings tx limit none",
                "remove the wallet's per-payment limit",
            ),
            (
                "/allow reads",
                "enable pipeline reads with the policy password",
            ),
            ("/deny reads", "disable pipeline reads"),
            ("/watchdog on|off", "turn stuck-payment prompts on or off"),
            (
                "/tor chain on|off",
                "route RPC and indexer traffic through Tor",
            ),
            (
                "/speedup limit economy|normal|express",
                "cap fee increases at 2x, 4x or 8x",
            ),
            (
                "/unflag",
                "clear a flagged session with the policy password",
            ),
            (
                "/unsaved payees allow|password|block",
                "pay unsaved addresses freely, with the policy password, or never (towards allow: policy password)",
            ),
            (
                "/payee cooloff 0|1|24|168",
                "a payee saved more recently needs the policy password, 0 (off) to 168 (shorter: policy password)",
            ),
        ],
    ),
    (
        "files",
        "attachments and document checks",
        &[
            (
                "/attach [--private] ~/invoice.pdf",
                "check and attach a file (Ctrl+O); --private keeps it on this machine",
            ),
            ("/detach", "drop all attachments (Ctrl+D)"),
            (
                "/detach $doc2",
                "drop one attachment, by handle or file name",
            ),
            (
                "/filter [regular|enhanced|maximum]",
                "view or change filtering for files, pasted text and web pages",
            ),
            (
                "/safety easy|medium|hard",
                "set document filtering using the level names",
            ),
        ],
    ),
    (
        "models",
        "model preferences and guided setup",
        &[
            (
                "/prefs",
                "open Preferences, including Planner and Extractor settings (F6)",
            ),
            ("/preferences", "alias for /prefs"),
            ("/settings", "alias for /prefs"),
            ("/onboard", "start guided setup"),
            ("/onboard stop", "leave guided setup"),
        ],
    ),
    (
        "agent",
        "agent access and session logs",
        &[
            ("/agent", "show which agents are allowed (requires --agent)"),
            ("/agent log", "show agent requests from this session"),
            ("/agent revoke <name|key|all>", "revoke agent access"),
            ("/agent off", "pause incoming agent requests"),
            ("/agent on", "resume incoming agent requests"),
        ],
    ),
    (
        "interface",
        "screens, panel and keyboard shortcuts",
        &[
            ("/home", "open the Home screen (F1)"),
            ("/chat", "open the conversation"),
            (
                "/panel [on|off|card|history]",
                "toggle the side panel or select a view",
            ),
            (
                "/clear",
                "clear the chat and the model's conversation memory",
            ),
            (
                "/mouse on|off",
                "enable wallet mouse controls or use terminal selection",
            ),
            ("/debug [on|off]", "toggle or set JSON and SQL diagnostics"),
            ("/help [topic]", "list command topics or show one topic"),
            ("/?", "alias for /help"),
            ("/quit", "exit the wallet"),
        ],
    ),
];

/// The same usage rows drive /help, completion and invalid-command feedback.
pub fn complete(typed: &str) -> Vec<(&'static str, &'static str)> {
    let typed = typed.to_ascii_lowercase();
    let mut seen = std::collections::HashSet::new();
    TOPICS
        .iter()
        .flat_map(|(_, _, rows)| rows.iter().copied())
        .filter_map(|(usage, _)| {
            let name = usage.split_ascii_whitespace().next()?;
            (name.starts_with(&typed) && seen.insert(name)).then_some((name, usage))
        })
        .collect()
}

pub fn command_error(text: &str) -> String {
    let name = text.split_whitespace().next().unwrap_or(text);
    let usages: Vec<&str> = TOPICS
        .iter()
        .flat_map(|(_, _, rows)| rows.iter().map(|(usage, _)| *usage))
        .filter(|usage| {
            usage
                .split_ascii_whitespace()
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .collect();
    if usages.is_empty() {
        format!("Unknown command {name}. Use /help to see the available commands.")
    } else {
        format!("Use {}.", usages.join(" or "))
    }
}

pub fn help(topic: Option<&str>) -> String {
    let table = |title: &str, header: &[&str], rows: Vec<Vec<String>>| {
        crate::table::table(title, header, rows).unwrap_or_default()
    };
    if let Some((name, _, cmds)) = topic.and_then(|t| {
        TOPICS
            .iter()
            .find(|(name, _, _)| name.eq_ignore_ascii_case(t))
    }) {
        return table(
            &format!("Help: {name}"),
            &["Type", "To"],
            cmds.iter()
                .map(|(command, meaning)| vec![command.to_string(), meaning.to_string()])
                .collect(),
        );
    }
    let mut text = table(
        "Help",
        &["Topic", "Covers", "Open with"],
        TOPICS
            .iter()
            .map(|(name, what, _)| {
                vec![name.to_string(), what.to_string(), format!("/help {name}")]
            })
            .collect(),
    );
    if let Some(topic) = topic {
        text = format!("Unknown help topic {topic:?}.\n\n{text}");
    }
    text += "\n\nType / for command suggestions or ? for keyboard shortcuts.";
    text
}

/// Commands handled here even when a model is set, so no model output can turn on reads,
/// set a password, add a wallet or clear pending payments: the user types these themselves.
/// The plain reads (`history`, `tx`, `tags`, `pending`) are here too, so they answer the same
/// way every time.
pub fn is_command(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    let w: Vec<&str> = lower.split_whitespace().collect();
    matches!(
        w.as_slice(),
        ["help" | "?" | "tags" | "pending"]
            | ["help", _]
            | ["set", "password"]
            | ["allow" | "deny", "reads"]
            | ["add", "wallet", _, _]
            | ["lock" | "unlock", "wallet", _]
            | ["move", "out", "of", _]
            | ["add", "ledger", _]
            | ["clear", "pending"]
            | ["batch", "mode", _]
            | ["recurring", "method", _]
            | ["speed", "up", _]
            | ["cancel", _]
            | ["watchdog", "on" | "off"]
            | ["tor", "chain", "on" | "off"]
            | ["speedup", "limit", "economy" | "normal" | "express"]
            | ["unsaved", "payees", "allow" | "password" | "block"]
            | ["payee", "cooloff", _]
            | ["remove", "tag", _]
            | ["tx", _]
            | ["history", ..]
            | ["export", ..]
            | ["mandates"]
            | ["pause" | "resume" | "cancel", "mandate", ..]
            | ["revoke", "mandates", ..]
            | ["fund", ..]
            | ["withdraw", ..]
            | ["rotate", "executor", ..]
            | ["calibrate"]
            | ["unflag"]
            | ["network", _]
            | ["rpcs" | "networks"]
            // Anything about providers stays local: a URL may hold an API key.
            | ["rpc", ..]
            | ["recent" | "context"]
            | ["responses", ..]
            | ["onboard", ..]
    ) || matches!(w.as_slice(), ["activity" | "incoming" | "inbound", rest @ ..] if matches!(activity(rest, None), Reply::Submit(_)))
        || lower.starts_with('{')
}

pub fn interpret(text: &str, default_payer: Option<&str>) -> Reply {
    interpret_with(text, default_payer, true)
}

/// `live`: stale forms (D138) answer `Reply::Stale`. Tests pass false to keep checking the
/// code those forms still have.
fn interpret_with(text: &str, default_payer: Option<&str>, live: bool) -> Reply {
    let one = |p: &str| one(p, default_payer, live);
    // `a & b` is stale (D138); the plan code below stays for when it comes back.
    if live && text.contains(" & ") {
        return Reply::Stale;
    }
    // Independent parts: one submit each, sharing a prompt id (meta 200, D91).
    if text.contains(" & ") {
        let mut parts = Vec::new();
        for p in text.split(" & ").map(str::trim).filter(|p| !p.is_empty()) {
            match one(p) {
                Reply::Submit(r) if r["intent"] == "settings" => return alone(p),
                Reply::Submit(request) => parts.push(Item::Request(request)),
                Reply::Unknown => return Reply::Unknown,
                Reply::Chat(why) => return Reply::Chat(format!("\"{p}\": {why}")),
                _ => return Reply::Chat(format!("\"{p}\": only requests can be parts")),
            }
        }
        return Reply::Plan(parts);
    }
    let parts: Vec<&str> = text
        .split(';')
        .flat_map(|p| p.split(" then "))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() < 2 {
        return one(text);
    }
    let mut steps = Vec::new();
    for p in parts {
        match one(p) {
            Reply::Submit(r) if r["intent"] == "settings" => return alone(p),
            Reply::Submit(request) => steps.push(Step {
                request,
                attachments: vec![],
            }),
            Reply::Unknown => return Reply::Unknown,
            Reply::Stale => return Reply::Stale,
            Reply::Chat(why) => return Reply::Chat(format!("\"{p}\": {why}")),
            _ => {
                return Reply::Chat(format!(
                    "\"{p}\": only payments and changes can be combined"
                ));
            }
        }
    }
    Reply::Sequence(steps)
}

/// A `settings` change is never one of several requests (PIPELINE-OUTPUT 3.7, D135).
fn alone(p: &str) -> Reply {
    Reply::Chat(format!("\"{p}\" has to be sent on its own."))
}

/// A leading slash asks the local parser to handle an explicit command.
pub fn slash(text: &str, default_payer: Option<&str>) -> Option<Reply> {
    let command = text.strip_prefix('/')?;
    if command.trim().is_empty() {
        return Some(Reply::Table(help(None)));
    }
    let reply = interpret(command, default_payer);
    match reply {
        Reply::Unknown => None,
        reply => Some(reply),
    }
}

fn one(text: &str, default_payer: Option<&str>, live: bool) -> Reply {
    let lower = text.trim().to_lowercase();
    let w: Vec<&str> = lower.split_whitespace().collect();
    // Original spelling, for addresses and paths.
    let orig: Vec<&str> = text.split_whitespace().collect();
    if live && stale(text, &w) {
        return Reply::Stale;
    }
    if text.trim_start().starts_with('{') {
        return match serde_json::from_str(text) {
            Ok(v) => Reply::Submit(v),
            Err(e) => Reply::Chat(format!("not a JSON object: {e}")),
        };
    }
    match w.as_slice() {
        [] => Reply::Chat(String::new()),
        ["status"] => Reply::Submit(json!({"intent": "status"})),
        ["balance"] => Reply::Submit(json!({"intent": "status", "sections": ["wallets"]})),
        ["status", sections @ ..] => {
            Reply::Submit(json!({"intent": "status", "sections": sections}))
        }
        ["link", payee, "to", tag] => {
            directory(json!({"change": "tag_link", "payee": payee, "tag": tag}))
        }
        ["unlink", payee] => directory(json!({"change": "tag_unlink", "payee": payee})),
        ["recent"] => Reply::Query(Query::Recent {
            limit: 0,
            results: false,
        }),
        ["context"] => Reply::Query(Query::Context),
        ["responses"] => Reply::Query(Query::Responses { limit: 0 }),
        ["responses", n] => match n.parse() {
            Ok(limit) => Reply::Query(Query::Responses { limit }),
            Err(_) => Reply::Chat("Say: responses, or responses 50".into()),
        },
        ["swap", amount, sell, "to" | "for", buy, rest @ ..] => {
            match after(&w, &["from"]).or(default_payer) {
                Some(payer) if rest.is_empty() || rest[0] == "from" => Reply::Submit(json!({
                    "intent": "swap", "payer": payer, "sell": sell, "buy": buy,
                    "exact": "sell", "amount": amount
                })),
                _ => Reply::Chat("Say: swap 0.1 eth to usdc [from savings]".into()),
            }
        }
        ["rate", base, quote] => {
            Reply::Submit(json!({"intent": "rate", "base": base, "quote": quote}))
        }
        ["rate", base, quote, amount] => {
            Reply::Submit(json!({"intent": "rate", "base": base, "quote": quote, "amount": amount}))
        }
        ["rate", ..] => Reply::Chat("Usage: /rate <base> <quote> [amount]".into()),
        ["help"] | ["?"] => Reply::Table(help(None)),
        ["help", topic] => Reply::Table(help(Some(topic))),
        ["pay" | "send", ..] => pay(&w[1..], default_payer),
        ["requests"] => Reply::Submit(json!({"intent": "status", "sections": ["requests"]})),
        ["cancel", "request", id] | ["mark", "request", id, "paid"] => {
            let action = if w[0] == "cancel" {
                "cancel"
            } else {
                "mark_paid"
            };
            match id.trim_start_matches('#').parse::<i64>() {
                Ok(id) => Reply::Submit(json!({"intent": "request", "action": action, "id": id})),
                Err(_) => Reply::Chat("Which request? Its number, from `requests`.".into()),
            }
        }
        ["request", ..] => request(&w[1..], default_payer),
        ["ask", who, "for", ..] => request_from(who, &w[3..], default_payer),
        ["add", "payee", name, addr, ..] => {
            // An ENS name is looked up by the engine, on Sepolia (D106).
            let field = if addr.ends_with(".eth") {
                "ens"
            } else {
                "address"
            };
            let mut change = json!({"change": "payee_add", "name": name, field: orig[3]});
            // `weekly cap 0.5 eth 500 usdc 500 usdt`: a cap is set in ETH and every token
            // together (D187, D188).
            for kind in ["weekly", "tx"] {
                if let Some(c) = after(&w, &[kind, "cap"]) {
                    change[format!("{kind}_cap")] = json!(c.trim_end_matches("eth"));
                }
                for (word, _) in TOKENS {
                    if let Some(u) = token_cap(&w, kind, word) {
                        change[format!("{word}_{kind}_cap")] = json!(u);
                    }
                }
            }
            directory(change)
        }
        // A wallet's own limit over everything it sends (D205): the same amounts as a cap.
        [
            "set",
            "wallet",
            name,
            kind @ ("weekly" | "tx"),
            "limit",
            rest @ ..,
        ] => {
            let value = rest.iter().find(|t| **t != "to");
            let mut change = json!({"change": "wallet_set_cap", "name": name});
            // The cap parser's own words: "limit" read as "cap".
            let as_cap: Vec<&str> = w
                .iter()
                .map(|t| if *t == "limit" { "cap" } else { *t })
                .collect();
            match value {
                Some(&"none") => {
                    change[format!("{kind}_cap")] = json!("none");
                    for (word, _) in TOKENS {
                        change[format!("{word}_{kind}_cap")] = json!("none");
                    }
                }
                Some(v)
                    if token_word(v).is_none()
                        && !rest
                            .get(1)
                            .is_some_and(|n| TOKENS.iter().any(|(t, _)| t == n)) =>
                {
                    change[format!("{kind}_cap")] = json!(v.trim_end_matches("eth"));
                }
                Some(_) => {}
                None => {
                    return Reply::Chat(
                        "Set it to what? Amounts in ETH, USDC and USDT (1 eth 1000 usdc 1000 usdt), or none."
                            .into(),
                    );
                }
            }
            for (word, _) in TOKENS {
                if let Some(u) = token_cap(&as_cap, kind, word) {
                    change[format!("{word}_{kind}_cap")] = json!(u);
                }
            }
            directory(change)
        }
        ["set", name, kind @ ("weekly" | "tx"), "cap", rest @ ..] => {
            let value = rest.iter().find(|t| **t != "to");
            let mut change = json!({"change": "payee_set_cap", "name": name});
            match value {
                // Removing takes every asset, as they are set together (D187, D188).
                Some(&"none") => {
                    change[format!("{kind}_cap")] = json!("none");
                    for (word, _) in TOKENS {
                        change[format!("{word}_{kind}_cap")] = json!("none");
                    }
                }
                Some(v)
                    if token_word(v).is_none()
                        && !rest
                            .get(1)
                            .is_some_and(|n| TOKENS.iter().any(|(t, _)| t == n)) =>
                {
                    change[format!("{kind}_cap")] = json!(v.trim_end_matches("eth"));
                }
                Some(_) => {}
                None => {
                    return Reply::Chat(
                        "Set it to what? Amounts in ETH, USDC and USDT (0.5 eth 500 usdc 500 usdt), or none."
                            .into(),
                    );
                }
            }
            for (word, _) in TOKENS {
                if let Some(u) = token_cap(&w, kind, word) {
                    change[format!("{word}_{kind}_cap")] = json!(u);
                }
            }
            directory(change)
        }
        ["remove", "payee", name] => directory(json!({"change": "payee_remove", "name": name})),
        ["add", "tag", name] => directory(json!({"change": "tag_add", "name": name})),
        ["remove", "tag", name] => directory(json!({"change": "tag_remove", "name": name})),
        ["tags"] => Reply::Query(Query::Tags),
        ["policy"] => Reply::Query(Query::Policy),
        ["pending"] => Reply::Query(Query::Pending),
        // Typed commands build the same intents a prompt would (D135): no `admin` message.
        ["clear", "pending"] => tx_control("clear_pending", None),
        ["batch", "mode", m] => {
            let mode = if *m == "ask" {
                m.to_string()
            } else {
                m.to_uppercase()
            };
            Reply::Submit(json!({"intent": "preferences", "batch_mode": mode}))
        }
        ["recurring", "method", m] => {
            Reply::Submit(json!({"intent": "preferences", "recurring_method": m}))
        }
        // No hash: the engine lists the pending payments to pick from.
        ["speed", "up"] => tx_control("speed_up", Some("stuck")),
        ["speed", "up", _] => tx_control("speed_up", Some(orig[2])),
        ["cancel"] => tx_control("cancel", Some("stuck")),
        ["cancel", _] => tx_control("cancel", Some(orig[1])),
        ["mandates"] => Reply::Query(Query::Mandates),
        ["recurring", "every", interval @ ..] => recurring_interval(interval, default_payer),
        [
            "every",
            every @ ("day" | "week" | "month"),
            "pay",
            rest @ ..,
        ] => recurring(every, rest, default_payer),
        [verb @ ("pause" | "resume" | "cancel"), "mandate", id, ..] => {
            let Some(payer) = after(&w, &["from"]).or(default_payer) else {
                return Reply::Chat("Which wallet? Try /pause mandate 3 from savings.".into());
            };
            let Ok(id) = id.trim_start_matches('#').parse::<u64>() else {
                return Reply::Chat("Which mandate? Use /mandates to find its number.".into());
            };
            let mut r = json!({"intent": "mandate", "payer": payer, "action": verb,
                               "mandates": [format!("#{id}")]});
            if *verb == "resume" {
                r["pay_missed"] = json!(w.contains(&"missed"));
            }
            Reply::Submit(r)
        }
        ["fund", rest @ ..] => fund(rest, default_payer),
        ["withdraw", rest @ ..] => withdraw(rest, default_payer),
        ["rotate", "executor", ..] => match after(&w, &["from"]).or(default_payer) {
            Some(payer) => {
                Reply::Submit(json!({"intent": "deposit", "action": "rotate", "payer": payer}))
            }
            None => Reply::Chat("From which wallet? Say: /rotate executor from savings".into()),
        },
        // The active network is filled in when it is sent (`stamp`): only it can be calibrated.
        ["calibrate"] => Reply::Submit(json!({"intent": "network", "action": "calibrate"})),
        ["network", n] => {
            Reply::Submit(json!({"intent": "network", "action": "use", "network": n}))
        }
        ["rpcs" | "networks"] => Reply::Networks,
        // The URL keeps its spelling (a key is case-sensitive); the name may have spaces.
        ["rpc", "add", network, name @ .., _url] if !name.is_empty() => Reply::Submit(
            json!({"intent": "network", "action": "add_rpc", "network": network,
                                 "rpc": name.join(" "), "url": orig[orig.len() - 1]}),
        ),
        ["rpc", "add", ..] => Reply::Chat("Use /rpc add <network> <name> <url>.".into()),
        ["rpc", verb @ ("use" | "remove"), name @ ..] if !name.is_empty() => {
            // On the active network, filled in when it is sent (`stamp`).
            let action = if *verb == "use" { "use" } else { "remove_rpc" };
            Reply::Submit(json!({"intent": "network", "action": action, "rpc": name.join(" ")}))
        }
        ["rpc", ..] => Reply::Chat(
            "Use /rpc use <name> or /rpc remove <name>. Run /rpcs to see the providers.".into(),
        ),
        ["revoke", "mandates", ..] => match after(&w, &["from"]).or(default_payer) {
            Some(p) => Reply::Submit(json!({"intent": "mandate", "payer": p, "action": "revoke"})),
            None => Reply::Chat("From which wallet? Say: revoke mandates from savings".into()),
        },
        ["speedup", "limit", l @ ("economy" | "normal" | "express")] => {
            Reply::Submit(json!({"intent": "preferences", "speedup_limit": l}))
        }
        // D206, D207: who may be paid without a step, and how long a new payee waits.
        ["unsaved", "payees", r @ ("allow" | "password" | "block")] => {
            Reply::Submit(json!({"intent": "preferences", "unsaved_payees": r}))
        }
        ["payee", "cooloff", h] => match h.trim_end_matches('h').parse::<u64>() {
            Ok(h) if h <= 168 => {
                Reply::Submit(json!({"intent": "preferences", "payee_cooloff_hours": h}))
            }
            _ => Reply::Chat("A cool-off is 0 (off) to 168 hours: payee cooloff 24".into()),
        },
        ["watchdog", on @ ("on" | "off")] => {
            Reply::Submit(json!({"intent": "preferences", "watchdog": *on == "on"}))
        }
        // D185: the engine routes its RPC and indexer calls through Tor.
        ["tor", "chain", on @ ("on" | "off")] => {
            Reply::Submit(json!({"intent": "preferences", "tor": *on == "on"}))
        }
        ["tx", _] => Reply::Query(Query::Tx {
            hash: orig[1].to_string(),
        }),
        ["history", rest @ ..] => log_query(rest, false),
        // Saved to a file by the wallet (`export.rs`), never by a model: the engine writes the CSV.
        ["export", "history", rest @ ..] | ["export", rest @ ..] => log_query(rest, true),
        ["activity", rest @ ..] => activity(rest, None),
        ["incoming" | "inbound", rest @ ..] => activity(rest, Some("in")),
        ["add", "wallet", name, _path] => Reply::AddWallet {
            name: name.to_string(),
            path: orig[3].to_string(),
        },
        // The `wallet` intent (D105): only the name; the file is picked on the engine's prompt.
        ["add", "wallet", name] => {
            Reply::Submit(json!({"intent": "wallet", "action": "add", "name": name}))
        }
        // Key management (policy engine D226, D227): only the wallet's name; where a move goes
        // is picked on the engine's prompt, and a Ledger's address is read from the device.
        ["lock", "wallet", name] => {
            Reply::Submit(json!({"intent": "wallet", "action": "lock", "name": name}))
        }
        ["unlock", "wallet", name] => {
            Reply::Submit(json!({"intent": "wallet", "action": "unlock", "name": name}))
        }
        ["move", "out", "of", name] => {
            Reply::Submit(json!({"intent": "wallet", "action": "move_out", "name": name}))
        }
        ["add", "ledger", name] => {
            Reply::Submit(json!({"intent": "wallet", "action": "add_ledger", "name": name}))
        }
        ["caps" | "limits"] => Reply::Query(Query::Caps),
        ["payees" | "wallets" | "directory"] => Reply::Query(Query::Directory),
        // Contacts with their linked tags and caps, in one table.
        ["contacts"] => Reply::Submit(json!({"intent": "status", "sections": ["payees", "caps"]})),
        // `--a` adds the retired ones (D140).
        ["contacts", "--a" | "-a" | "--all"] => {
            Reply::Submit(json!({"intent": "status", "sections": ["payees", "caps", "retired"]}))
        }
        ["set", "password"] => settings("change_password"),
        ["allow", "reads"] => settings("allow_reads"),
        ["deny", "reads"] => settings("deny_reads"),
        // Clears the prompt guard's flag early (D141).
        ["unflag"] => settings("unflag"),
        ["how", "much", "did", "i", "spend", rest @ ..] => spent(rest),
        _ => Reply::Unknown,
    }
}

fn fund(mut args: &[&str], default_payer: Option<&str>) -> Reply {
    let usage = || {
        Reply::Chat("Use /fund deposit 0.1 [gas 0.01] or /fund gas 0.01. Add `from <wallet>` to choose a wallet.".into())
    };
    let (mut payer, mut deposit, mut gas) = (None, None, None);
    while !args.is_empty() {
        args = match args {
            ["deposit", amount, rest @ ..] if deposit.is_none() && is_positive_amount(amount) => {
                deposit = Some(*amount);
                rest
            }
            ["gas", amount, rest @ ..] if gas.is_none() && is_positive_amount(amount) => {
                gas = Some(*amount);
                rest
            }
            ["from", wallet, rest @ ..] if payer.is_none() => {
                payer = Some(*wallet);
                rest
            }
            _ => return usage(),
        };
    }
    if deposit.is_none() && gas.is_none() {
        return usage();
    }
    let Some(payer) = payer.or(default_payer) else {
        return Reply::Chat("Which wallet? Try /fund deposit 0.1 from savings.".into());
    };
    let mut request = json!({"intent": "deposit", "action": "fund", "payer": payer});
    if let Some(amount) = deposit {
        request["deposit"] = json!(amount);
    }
    if let Some(amount) = gas {
        request["gas"] = json!(amount);
    }
    Reply::Submit(request)
}

fn withdraw(args: &[&str], default_payer: Option<&str>) -> Reply {
    let (amount, rest) = match args {
        [amount, rest @ ..] if *amount == "all" || is_positive_amount(amount) => (*amount, rest),
        _ => ("all", args),
    };
    let (sweep_gas, rest) = match rest {
        ["and", "gas", rest @ ..] | ["gas", rest @ ..] => (true, rest),
        _ => (false, rest),
    };
    let (payer, sweep_gas) =
        match rest {
            [] => (default_payer, sweep_gas),
            ["from", wallet] => (Some(*wallet), sweep_gas),
            ["from", wallet, "and", "gas"] | ["from", wallet, "gas"] if !sweep_gas => {
                (Some(*wallet), true)
            }
            _ => return Reply::Chat(
                "Use /withdraw <amount|all> [and gas] [from <wallet>], for example /withdraw 0.1."
                    .into(),
            ),
        };
    let Some(payer) = payer else {
        return Reply::Chat("Which wallet? Try /withdraw 0.1 from savings.".into());
    };
    Reply::Submit(
        json!({"intent": "deposit", "action": "withdraw", "payer": payer,
                         "amount": amount, "sweep_gas": sweep_gas}),
    )
}

fn directory(change: Value) -> Reply {
    Reply::Submit(json!({"intent": "directory", "changes": [change]}))
}

fn settings(action: &str) -> Reply {
    Reply::Submit(json!({"intent": "settings", "action": action}))
}

fn tx_control(action: &str, target: Option<&str>) -> Reply {
    let mut r = json!({"intent": "tx_control", "action": action});
    if let Some(t) = target {
        r["target"] = json!(t);
    }
    Reply::Submit(r)
}

/// A `pay`'s `tags`: the first tag the user named, suggested for every payee (D91: one tag
/// per payment, which the card lets the user change).
pub fn with_tags(mut request: Value, tags: &[String]) -> Value {
    let n = request["payees"].as_array().map_or(0, Vec::len);
    if let Some(t) = tags.first() {
        request["tags"] = json!(vec![t; n]);
    }
    request
}

/// Every word after each `tag`.
fn tags(w: &[&str]) -> Vec<String> {
    w.windows(2)
        .filter(|p| p[0] == "tag")
        .map(|p| p[1].to_string())
        .collect()
}

/// Parse filters in order so a tag or payee named "json" or "123" stays a name.
fn log_query(mut words: &[&str], export: bool) -> Reply {
    let mut format = None;
    let mut limit = None;
    let mut when = None;
    let mut tags = Vec::new();
    let mut payee = None;
    while !words.is_empty() {
        words = match words {
            ["tag", name, rest @ ..] if filter_name(name) => {
                tags.push((*name).to_owned());
                rest
            }
            ["to", name, rest @ ..] if payee.is_none() && filter_name(name) => {
                payee = Some((*name).to_owned());
                rest
            }
            [kind @ ("csv" | "json"), rest @ ..] if export && format.is_none() => {
                format = Some(if *kind == "csv" {
                    LogFormat::Csv
                } else {
                    LogFormat::Json
                });
                rest
            }
            [n, rest @ ..] if limit.is_none() && n.len() <= 3 && positive_count(n) => {
                limit = n.parse().ok();
                rest
            }
            [date, rest @ ..] if when.is_none() && time_filter(date) => {
                when = Some(*date);
                rest
            }
            _ => {
                let (command, suffix) = if export {
                    ("/export history", " [csv|json]")
                } else {
                    ("/history", "")
                };
                return Reply::Chat(format!(
                    "Use {command} [1-999] [7d|2026-06|2026-06-01] [tag <name>] [to <payee>]{suffix}."
                ));
            }
        };
    }
    let month = when.filter(|t| t.len() == 7 && t.as_bytes()[4] == b'-');
    Reply::Query(Query::Log {
        since: when.filter(|_| month.is_none()).map(str::to_owned),
        until: None,
        month: month.map(str::to_owned),
        tags,
        payee,
        status: None,
        limit: limit.unwrap_or(if export { MAX_LOG_ROWS } else { 0 }),
        format: format.unwrap_or(if export {
            LogFormat::Csv
        } else {
            LogFormat::Rows
        }),
        direction: None,
    })
}

fn positive_count(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u32>().is_ok_and(|n| n > 0)
}

/// Check the spelling here. The daemon resolves the time range and validates the calendar date.
fn time_filter(s: &str) -> bool {
    let digits = |value: &str, len| value.len() == len && value.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = s.split('-').collect();
    match parts.as_slice() {
        [year, month, day] => digits(year, 4) && digits(month, 2) && digits(day, 2),
        [year, month] => digits(year, 4) && digits(month, 2),
        [word] => {
            digits(word, 4)
                || word
                    .strip_suffix(['s', 'm', 'h', 'd', 'w'])
                    .is_some_and(|n| {
                        n.bytes().all(|b| b.is_ascii_digit()) && n.parse::<u64>().is_ok()
                    })
        }
        _ => false,
    }
}

/// An unquoted name, address or ENS name in a read filter.
fn filter_name(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Build an activity request only when every option is understood.
fn activity(mut words: &[&str], direction: Option<&str>) -> Reply {
    let mut r = json!({"intent": "activity"});
    while !words.is_empty() {
        let (key, value, rest) = match words {
            [d @ ("in" | "out"), rest @ ..] if direction.is_none_or(|fixed| fixed == *d) => {
                ("direction", json!(d), rest)
            }
            ["new" | "unsynced" | "missing", rest @ ..] => ("unsynced", json!(true), rest),
            ["wallet", name, rest @ ..] if filter_name(name) => ("wallets", json!([name]), rest),
            ["with" | "from", name, rest @ ..] if filter_name(name) => {
                ("counterparty", json!(name), rest)
            }
            ["since", date, rest @ ..] if time_filter(date) => ("since", json!(date), rest),
            ["last", count, rest @ ..] if positive_count(count) => (
                "limit",
                json!(count.parse::<u32>().expect("validated count")),
                rest,
            ),
            _ => return activity_usage(direction),
        };
        if r.get(key).is_some() {
            return activity_usage(direction);
        }
        r[key] = value;
        words = rest;
    }
    if let Some(direction) = direction {
        r["direction"] = json!(direction);
    }
    Reply::Submit(r)
}

fn activity_usage(direction: Option<&str>) -> Reply {
    let command = if direction.is_some() {
        "/incoming"
    } else {
        "/activity [in|out]"
    };
    Reply::Chat(format!(
        "Use {command} [new] [wallet <name>] [with <payee>] [since 7d] [last <count>]."
    ))
}

/// The word after the sequence `seq`, if any.
fn after<'a>(w: &[&'a str], seq: &[&str]) -> Option<&'a str> {
    w.windows(seq.len() + 1)
        .find(|win| win[..seq.len()] == *seq)
        .map(|win| win[seq.len()])
}

fn is_amount(t: &str) -> bool {
    let (whole, frac) = t.split_once('.').unwrap_or((t, ""));
    !(whole.is_empty() && frac.is_empty())
        && whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
}

fn is_positive_amount(t: &str) -> bool {
    is_amount(t) && t.bytes().any(|b| matches!(b, b'1'..=b'9'))
}

/// The tokens a typed command can name (D187, D188): the word typed and the engine's symbol.
const TOKENS: &[(&str, &str)] = &[("usdc", "USDC"), ("usdt", "USDT")];

/// An amount word: `0.01`, `0.01eth`, `5usdc`, `20usdt` or `$20`.
fn eth_amount(t: &str) -> Option<&str> {
    let t = t.strip_prefix('$').unwrap_or(t);
    let amount = std::iter::once("eth")
        .chain(TOKENS.iter().map(|(w, _)| *w))
        .find_map(|suffix| t.strip_suffix(suffix))
        .unwrap_or(t);
    is_amount(amount).then_some(amount)
}

/// `5usdc` -> `("5", "usdc")`: an amount with a token attached.
fn token_word(t: &str) -> Option<(&str, &'static str)> {
    TOKENS
        .iter()
        .find_map(|(w, _)| t.strip_suffix(w).filter(|a| is_amount(a)).map(|a| (a, *w)))
}

/// The `token` amount typed in a `<kind> cap ...` phrase: `5 usdc` or `5usdc`, before the
/// next `tx`/`weekly` phrase.
fn token_cap<'a>(w: &[&'a str], kind: &str, token: &str) -> Option<&'a str> {
    let start = w.windows(2).position(|p| p == [kind, "cap"])? + 2;
    let rest = &w[start..];
    let end = (rest.iter())
        .position(|t| matches!(*t, "tx" | "weekly"))
        .unwrap_or(rest.len());
    let rest = &rest[..end];
    rest.iter().enumerate().find_map(|(i, t)| {
        token_word(t)
            .filter(|(_, w)| *w == token)
            .map(|(a, _)| a)
            .or_else(|| (rest.get(i + 1) == Some(&token) && is_amount(t)).then_some(*t))
    })
}

/// Words that name an asset or the dollar, never a payee.
const ASSET_WORDS: &[&str] = &["eth", "usdc", "usdt", "usd", "dollar", "dollars", "in", "$"];

/// The token a typed payment names (D187, D188): `Ok(None)` for ETH, `Ok(Some(symbol))` for
/// a token, or what to ask when it is unclear. Dollars alone aren't an asset, and a typed
/// command pays in one asset.
fn typed_asset(w: &[&str]) -> Result<Option<&'static str>, String> {
    let named = |word: &str| {
        w.iter()
            .any(|t| *t == word || (t.ends_with(word) && eth_amount(t).is_some()))
    };
    let tokens: Vec<&'static str> = TOKENS
        .iter()
        .filter(|(word, _)| named(word))
        .map(|(_, symbol)| *symbol)
        .collect();
    let eth = named("eth");
    let dollars = w
        .iter()
        .any(|t| matches!(*t, "usd" | "dollar" | "dollars") || t.starts_with('$'));
    match (tokens.as_slice(), eth, dollars) {
        ([_, _, ..], _, _) | ([_], true, _) => Err(
            "One asset per typed payment: send the ETH, USDC and USDT parts separately.".into(),
        ),
        ([t], false, _) => Ok(Some(*t)),
        ([], false, true) => Err(
            "Dollars in which token? Say USDC or USDT, like: pay kabir 20 usdt.".into(),
        ),
        ([], true, true) => Err(
            "Dollars in ETH need an exchange rate, which isn't supported yet; say the ETH amount, or pay in USDC or USDT.".into(),
        ),
        ([], _, false) => Ok(None),
    }
}

/// `pay vinay 0.01 [eth] [from savings]`, `pay 0.01 eth to vinay [from savings]`, or the same
/// in a token: `pay vinay 5 usdc`, `pay kabir 20 usdt`, `pay kabir $20 in usdt` (D187, D188).
fn pay(w: &[&str], default_payer: Option<&str>) -> Reply {
    let asset = match typed_asset(w) {
        Ok(a) => a,
        Err(ask) => return Reply::Chat(ask),
    };
    let Some(amount) = w.iter().find_map(|t| eth_amount(t)) else {
        return Reply::Chat(
            "How much? Say it in ETH like 0.01, or in a token like 5 usdc or 20 usdt.".into(),
        );
    };
    let payer = after(w, &["from"]).or(default_payer);
    // Several payees: "pay vinay 0.01 and rahul 0.02", name then amount each time.
    let body: Vec<&str> = w
        .iter()
        .take_while(|t| !matches!(**t, "from" | "tag"))
        .map(|t| t.trim_end_matches(','))
        .filter(|t| !matches!(*t, "and" | "to" | "") && !ASSET_WORDS.contains(t))
        .collect();
    if let Some(payer) = payer
        && body.len() >= 4
        && body.len().is_multiple_of(2)
        && body
            .chunks(2)
            .all(|p| !is_amount(p[0]) && eth_amount(p[1]).is_some())
    {
        let payees: Vec<&str> = body.iter().step_by(2).copied().collect();
        let amounts: Vec<&str> = body
            .iter()
            .skip(1)
            .step_by(2)
            .filter_map(|t| eth_amount(t))
            .collect();
        return Reply::Submit(with_asset(
            with_tags(
                json!({"intent": "pay", "payer": payer, "payees": payees, "amounts": amounts}),
                &tags(w),
            ),
            asset,
        ));
    }
    let payee = after(w, &["to"]).or_else(|| {
        w.iter()
            .take_while(|t| **t != "from")
            .find(|t| {
                eth_amount(t).is_none() && !matches!(**t, "to" | "tag") && !ASSET_WORDS.contains(t)
            })
            .copied()
    });
    match (payee, payer) {
        (None, _) => Reply::Chat("Pay whom?".into()),
        (_, None) => Reply::Chat("Which wallet? Use /add wallet <name> to add one.".into()),
        (Some(payee), Some(payer)) => Reply::Submit(with_asset(
            with_tags(
                json!({"intent": "pay", "payer": payer, "payees": [payee], "amounts": [amount]}),
                &tags(w),
            ),
            asset,
        )),
    }
}

/// Adds `assets` (one entry per payee) for a token payment; ETH leaves it out.
fn with_asset(mut v: Value, asset: Option<&str>) -> Value {
    if let Some(a) = asset {
        let n = v["payees"].as_array().map_or(0, Vec::len);
        v["assets"] = json!(vec![a; n]);
    }
    v
}

/// `request 0.5 eth from alice [into savings]`: ask someone to pay the user. The wallet is
/// the one that receives.
fn request(w: &[&str], default_wallet: Option<&str>) -> Reply {
    match after(w, &["from"]) {
        Some(who) => request_from(who, w, default_wallet),
        None => Reply::Chat("From whom? Try /request 0.5 ETH from alice.".into()),
    }
}

/// The amount and the receiving wallet for a request to `who`.
fn request_from(who: &str, w: &[&str], default_wallet: Option<&str>) -> Reply {
    let asset = match typed_asset(w) {
        Ok(a) => a,
        Err(ask) => return Reply::Chat(ask),
    };
    let Some(amount) = w.iter().find_map(|t| eth_amount(t)) else {
        return Reply::Chat("How much? Say it in ETH like 0.5, or in a token like 20 usdt.".into());
    };
    let Some(wallet) = after(w, &["into"]).or(default_wallet) else {
        return Reply::Chat(
            "Which wallet should receive the payment? Use /add wallet <name> to add one.".into(),
        );
    };
    let mut v = json!({
        "intent": "request",
        "wallet": wallet,
        "counterparty": who,
        "amount": amount,
    });
    if let Some(a) = asset {
        v["asset"] = json!(a);
    }
    Reply::Submit(v)
}

/// Parse the interval after `/recurring every`, retaining calendar months as months.
fn recurring_interval(w: &[&str], default_payer: Option<&str>) -> Reply {
    let (n, unit, tail) = match w {
        [unit, "pay", tail @ ..] => (1, *unit, tail),
        [n, unit, "pay", tail @ ..] => match n.parse::<u32>() {
            Ok(n) if n > 0 => (n, *unit, tail),
            _ => return Reply::Chat(
                "Use a positive interval, such as /recurring every 3 days pay vinay 0.01 10 times"
                    .into(),
            ),
        },
        _ => return Reply::Chat("Say: /recurring every 3 days pay vinay 0.01 10 times".into()),
    };
    let every = match unit {
        "day" | "days" if n <= 36_500 => format!("{n}d"),
        "week" | "weeks" if n <= 5_214 => format!("{}d", n * 7),
        "month" | "months" if n <= 1_200 => format!("{n}m"),
        _ => {
            return Reply::Chat(
                "Use days, weeks, or months with a reasonable positive interval.".into(),
            );
        }
    };
    recurring(&every, tail, default_payer)
}

/// "every week pay vinay 0.01 4 times [from savings] [start 2026-12-01]": one mandate, its
/// cap per payment the amount itself. Starts today unless a start is given.
fn recurring(every: &str, w: &[&str], default_payer: Option<&str>) -> Reply {
    let (Some(payee), Some(amount)) = (w.first(), w.get(1).filter(|t| is_amount(t))) else {
        return Reply::Chat("Say: /recurring every week pay vinay 0.01 4 times".into());
    };
    let Some(count) = w.get(2).and_then(|t| t.parse::<u32>().ok()) else {
        return Reply::Chat(
            "How many times? Say: /recurring every week pay vinay 0.01 4 times".into(),
        );
    };
    let Some(payer) = after(w, &["from"]).or(default_payer) else {
        return Reply::Chat("Which wallet? Use /add wallet <name> to add one.".into());
    };
    let start = after(w, &["start"])
        .map(str::to_string)
        .unwrap_or_else(today);
    let mut req = json!({"intent": "recurring", "payer": payer, "payees": [payee],
        "amounts": [amount], "starts": [start], "every": [every], "counts": [count],
        "caps": [amount]});
    // "by deposit": the engine's executor pays from a deposit instead of the payee collecting.
    if let Some(by) = w.windows(2).position(|p| p == ["by", "deposit"]) {
        req["method"] = json!("batch_payer");
        let knobs = &w[by + 2..];
        let num = |k: &str| after(knobs, &[k]).and_then(|t| t.parse::<u32>().ok());
        if let Some(n) = num("deposit") {
            req["deposit_cycles"] = json!(n);
        }
        if let Some(n) = num("align") {
            req["align_days"] = json!(n);
        }
        if w.windows(2).any(|p| p == ["skip", "missed"]) {
            req["skip_missed"] = json!(true);
        }
    }
    Reply::Submit(req)
}

/// Today's UTC date, `YYYY-MM-DD` (H. Hinnant's civil-from-days).
pub fn today() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// "How much did I spend this week to vinay on rent": the model's job is to write this SQL
/// from `query schema`; the mock fills a template. Names are checked before they go in.
fn spent(w: &[&str]) -> Reply {
    let safe = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    let window = if w.contains(&"today") {
        "'start of day'"
    } else if w.contains(&"month") {
        "'-30 days'"
    } else if w.contains(&"ever") || w.contains(&"total") {
        "'-100 years'"
    } else {
        "'-7 days'"
    };
    // Every payment from the user's addresses, this wallet's and other apps' (D147). A tag
    // exists only on this wallet's payments, so `on <tag>` reads `transactions` alone.
    let tag = after(w, &["on"]).filter(|n| safe(n));
    let mut sql = if tag.is_some() {
        format!(
            "SELECT coalesce(sum(t.amount_gwei), 0) AS total_gwei, count(*) AS payments \
             FROM transactions t WHERE t.status IN ('sent','confirmed') \
             AND t.occurred_at >= unixepoch('now', {window})"
        )
    } else {
        format!(
            "SELECT coalesce(sum(t.amount_gwei), 0) AS total_gwei, count(*) AS payments \
             FROM all_transfers t WHERE t.direction = 'out' AND t.asset = 'ETH' \
             AND t.status IN ('sent','confirmed') AND t.at >= unixepoch('now', {window})"
        )
    };
    if let Some(name) = after(w, &["to"]).filter(|n| safe(n)) {
        sql += &if tag.is_some() {
            format!(" AND t.payee_name = '{name}'")
        } else {
            format!(" AND t.counterparty_name = '{name}'")
        };
    }
    if let Some(tag) = tag {
        sql +=
            &format!(" AND t.tx_id IN (SELECT tx_id FROM transaction_tags WHERE tag_id = '{tag}')");
    }
    Reply::Query(Query::Sql { sql })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D188: typed USDT payments and requests; dollars need a token; one asset per command.
    #[test]
    fn typed_usdt_payments_and_requests() {
        let pay = |t: &str| slash(t, Some("savings"));
        for typed in [
            "/pay kabir 20 usdt",
            "/pay kabir 20usdt",
            "/pay kabir $20 in usdt",
            "/pay 20 usdt to kabir",
            "/pay kabir 20 dollars in usdt",
        ] {
            assert_eq!(
                pay(typed),
                Some(Reply::Submit(
                    json!({"intent":"pay","payer":"savings","payees":["kabir"],"amounts":["20"],"assets":["USDT"]})
                )),
                "{typed}"
            );
        }
        assert_eq!(
            pay("/pay kabir 10 and riya 5 usdt"),
            Some(Reply::Submit(
                json!({"intent":"pay","payer":"savings","payees":["kabir","riya"],"amounts":["10","5"],"assets":["USDT","USDT"]})
            ))
        );
        // ETH stays as it was: no assets field.
        assert_eq!(
            pay("/pay kabir 0.01 eth"),
            Some(Reply::Submit(
                json!({"intent":"pay","payer":"savings","payees":["kabir"],"amounts":["0.01"]})
            ))
        );
        for unclear in [
            "/pay kabir 20 dollars",
            "/pay kabir $20",
            "/pay kabir 20 dollars in eth",
            "/pay kabir 1 eth 5 usdt",
            "/pay kabir 1 usdc 5 usdt",
        ] {
            assert!(matches!(pay(unclear), Some(Reply::Chat(_))), "{unclear}");
        }
        assert_eq!(
            slash("/request 20 usdt from alice", Some("savings")),
            Some(Reply::Submit(
                json!({"intent":"request","wallet":"savings","counterparty":"alice","amount":"20","asset":"USDT"})
            ))
        );
    }

    /// The parser with the stale forms on (D138): these tests keep checking their code.
    fn interpret(text: &str, default_payer: Option<&str>) -> Reply {
        interpret_with(text, default_payer, false)
    }

    /// Every help example backed by the parser reaches an action or renders its help.
    // regression: policy-engine D224
    #[test]
    fn every_help_example_runs() {
        let mut checked = 0;
        for (_, _, rows) in TOPICS {
            for (example, _) in *rows {
                let name = example.split_whitespace().next().unwrap();
                if matches!(
                    name,
                    "/wallet"
                        | "/use"
                        | "/attach"
                        | "/detach"
                        | "/filter"
                        | "/safety"
                        | "/prefs"
                        | "/preferences"
                        | "/settings"
                        | "/onboard"
                        | "/home"
                        | "/chat"
                        | "/chart"
                        | "/charts"
                        | "/panel"
                        | "/mouse"
                        | "/debug"
                        | "/agent"
                        | "/quit"
                ) || *example == "/clear"
                {
                    continue;
                }
                let mut optional = false;
                let mut words = Vec::new();
                for word in example.split_whitespace() {
                    if word.starts_with('[') {
                        optional = true;
                    }
                    if !optional {
                        words.push(match word {
                            "<network>" => "anvil",
                            "<name>" => "local",
                            "<url>" => "http://127.0.0.1:8545",
                            word => word.split('|').next().unwrap(),
                        });
                    }
                    if word.ends_with(']') {
                        optional = false;
                    }
                }
                let typed = words.join(" ");
                let reply = slash(&typed, Some("savings"));
                assert!(
                    matches!(
                        reply,
                        Some(
                            Reply::Submit(_)
                                | Reply::Query(_)
                                | Reply::Sequence(_)
                                | Reply::Networks
                                | Reply::AddWallet { .. }
                                | Reply::Table(_)
                        )
                    ),
                    "{typed}: {reply:?}"
                );
                checked += 1;
            }
        }
        assert!(checked > 30, "{checked}");
    }

    #[test]
    fn stale_forms_are_never_run() {
        for t in [
            "send 1 eth to vinay",
            "pay vinay 1 from savings",
            "ask alice for 0.5",
            "swap 1 eth to usdc",
            "every week pay vinay 0.01 4 times",
            "resume mandate 3 missed",
            "revoke mandates",
            "rotate executor",
            "set vinay weekly cap 1",
            "speed up",
            "cancel",
            "networks",
            "status caps",
            "recent",
            "responses 5",
            "limits",
            "payees",
            "{\"intent\": \"status\"}",
            "pay vinay 1 & pay rahul 1",
            "pay vinay 1; send 1 to rahul",
        ] {
            assert_eq!(super::interpret(t, Some("savings")), Reply::Stale, "{t}");
            assert_eq!(
                slash(&format!("/{t}"), Some("savings")),
                Some(Reply::Stale),
                "/{t}"
            );
        }
        // What /help lists still runs.
        for t in [
            "pay vinay 1",
            "status",
            "rpc add sepolia mine https://x.example",
            "rpc use mine",
            "rpc remove mine",
            "calibrate",
            "cancel 0xab",
        ] {
            assert!(
                matches!(super::interpret(t, Some("savings")), Reply::Submit(_)),
                "{t}"
            );
        }
    }

    #[test]
    fn help_is_short_topics_then_one_topic() {
        let Reply::Table(all) = interpret("help", None) else {
            panic!()
        };
        assert!(all.starts_with("Help\nTopic"), "{all}");
        assert!(all.lines().count() <= TOPICS.len() + 5, "short: {all}");
        let Reply::Table(pay) = interpret("help Pay", None) else {
            panic!()
        };
        assert!(pay.starts_with("Help: pay\n") && pay.contains("request 0.5 from alice"));
        // An unknown topic shows the topics; nonsense no longer dumps the help.
        assert!(
            matches!(interpret("help xyz", None), Reply::Table(t) if t.starts_with("Unknown help topic") && t.contains("/help settings"))
        );
        // Nonsense is the pipeline's to try.
        assert_eq!(interpret("blah blah", None), Reply::Unknown);
    }

    #[test]
    fn slash_commands_use_local_parser() {
        assert!(matches!(
            slash("/pay vinay 0.01", Some("savings")),
            Some(Reply::Submit(_))
        ));
        assert!(
            matches!(slash("/pay vinay 0.05eth", Some("savings")), Some(Reply::Submit(v)) if v["amounts"] == json!(["0.05"]))
        );
        assert!(matches!(
            slash("/request 0.5 from alice", Some("savings")),
            Some(Reply::Submit(_))
        ));
        assert_eq!(
            slash("/every week pay vinay 0.01 4 times", Some("savings")),
            Some(Reply::Stale),
            "not in /help (D138)"
        );
        for (command, every, count) in [
            ("/recurring every week pay vinay 0.01 12 times", "7d", 12),
            ("/recurring every 3 days pay vinay 0.01 10 times", "3d", 10),
            ("/recurring every 2 months pay vinay 0.002 5 times", "2m", 5),
        ] {
            let Some(Reply::Submit(v)) = slash(command, Some("savings")) else {
                panic!("{command} did not create a schedule");
            };
            assert_eq!(v["every"], json!([every]));
            assert_eq!(v["counts"], json!([count]));
        }
        assert!(matches!(
            slash(
                "/recurring every 0 days pay vinay 0.01 5 times",
                Some("savings")
            ),
            Some(Reply::Chat(_))
        ));
        assert!(slash("pay vinay 0.01", Some("savings")).is_none());
        assert!(slash("/nope", Some("savings")).is_none());
    }

    // regression: policy engine D247
    #[test]
    fn slash_rate_submits_the_requested_conversion() {
        for (command, expected) in [
            (
                "/rate USDT USDC 10.25",
                json!({"intent":"rate","base":"usdt","quote":"usdc","amount":"10.25"}),
            ),
            (
                "/rate USDC ETH",
                json!({"intent":"rate","base":"usdc","quote":"eth"}),
            ),
        ] {
            assert_eq!(slash(command, None), Some(Reply::Submit(expected)));
        }
        assert!(matches!(slash("/rate USDC", None), Some(Reply::Chat(_))));
    }

    fn submitted(text: &str) -> Value {
        match interpret(text, Some("savings")) {
            Reply::Submit(v) => v,
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn phrases_become_pipeline_outputs_the_engine_accepts() {
        let cases = [
            (
                "pay vinay 0.01",
                json!({"intent":"pay","payer":"savings","payees":["vinay"],"amounts":["0.01"]}),
            ),
            (
                "Send 0.5 ETH to vinay from rent",
                json!({"intent":"pay","payer":"rent","payees":["vinay"],"amounts":["0.5"]}),
            ),
            (
                "add payee vinay 0x70997970C51812dc3A010C7d01b50e0d17dc79C8 weekly cap 0.5 eth 500 usdc 400usdt",
                json!({"intent":"directory","changes":[{"change":"payee_add","name":"vinay",
                    "address":"0x70997970C51812dc3A010C7d01b50e0d17dc79C8","weekly_cap":"0.5","usdc_weekly_cap":"500","usdt_weekly_cap":"400"}]}),
            ),
            (
                "set vinay tx cap to none",
                json!({"intent":"directory","changes":[{"change":"payee_set_cap","name":"vinay","tx_cap":"none","usdc_tx_cap":"none","usdt_tx_cap":"none"}]}),
            ),
            // A wallet's own limit (D205).
            (
                "set wallet savings weekly limit 1 eth 1000 usdc 1000 usdt",
                json!({"intent":"directory","changes":[{"change":"wallet_set_cap","name":"savings","weekly_cap":"1","usdc_weekly_cap":"1000","usdt_weekly_cap":"1000"}]}),
            ),
            (
                "set wallet savings tx limit to none",
                json!({"intent":"directory","changes":[{"change":"wallet_set_cap","name":"savings","tx_cap":"none","usdc_tx_cap":"none","usdt_tx_cap":"none"}]}),
            ),
            (
                "remove payee vinay",
                json!({"intent":"directory","changes":[{"change":"payee_remove","name":"vinay"}]}),
            ),
            (
                "add tag rent",
                json!({"intent":"directory","changes":[{"change":"tag_add","name":"rent"}]}),
            ),
            ("status", json!({"intent":"status"})),
            (
                "status caps payees",
                json!({"intent":"status","sections":["caps","payees"]}),
            ),
            (
                "link rahul to rent",
                json!({"intent":"directory","changes":[{"change":"tag_link","payee":"rahul","tag":"rent"}]}),
            ),
            (
                "unlink rahul",
                json!({"intent":"directory","changes":[{"change":"tag_unlink","payee":"rahul"}]}),
            ),
            (
                "swap 0.1 eth to usdc",
                json!({"intent":"swap","payer":"savings","sell":"eth","buy":"usdc","exact":"sell","amount":"0.1"}),
            ),
            (
                "rate eth usdc",
                json!({"intent":"rate","base":"eth","quote":"usdc"}),
            ),
            (
                "add payee alice Alice.eth weekly cap 1 eth 2000usdc 2000 usdt",
                json!({"intent":"directory","changes":[{"change":"payee_add","name":"alice",
                    "ens":"Alice.eth","weekly_cap":"1","usdc_weekly_cap":"2000","usdt_weekly_cap":"2000"}]}),
            ),
            (
                "pay alice.eth 0.01",
                json!({"intent":"pay","payer":"savings","payees":["alice.eth"],"amounts":["0.01"]}),
            ),
            (
                "add wallet travel",
                json!({"intent":"wallet","action":"add","name":"travel"}),
            ),
            (
                r#"{"intent":"status","requested_at":1}"#,
                json!({"intent":"status","requested_at":1}),
            ),
            (
                "request 0.5 eth from alice",
                json!({"intent":"request","wallet":"savings","counterparty":"alice","amount":"0.5"}),
            ),
            (
                "Ask vinay for 0.25 into rent",
                json!({"intent":"request","wallet":"rent","counterparty":"vinay","amount":"0.25"}),
            ),
            (
                "requests",
                json!({"intent":"status","sections":["requests"]}),
            ),
            (
                "cancel request #3",
                json!({"intent":"request","action":"cancel","id":3}),
            ),
            (
                "Mark request 4 paid",
                json!({"intent":"request","action":"mark_paid","id":4}),
            ),
        ];
        for (text, want) in cases {
            let got = submitted(text);
            assert_eq!(got, want, "{text}");
            let mut stamped = got.clone();
            stamped["requested_at"] = json!(1);
            policy_engine::input::parse(&stamped.to_string())
                .unwrap_or_else(|e| panic!("{text}: {e:#}"));
        }
    }

    #[test]
    fn independent_parts_are_separate_requests() {
        let Reply::Plan(p) = interpret(
            "status & pay rahul 0.01 tag food & swap 1 eth to usdc",
            Some("savings"),
        ) else {
            panic!()
        };
        let p: Vec<_> = (p.into_iter())
            .map(|i| match i {
                Item::Request(r) => r,
                other => panic!("{other:?}"),
            })
            .collect();
        let intents: Vec<_> = p.iter().map(|r| r["intent"].as_str().unwrap()).collect();
        assert_eq!(intents, ["status", "pay", "swap"]);
        assert_eq!(p[1]["tags"], json!(["food"]));
        assert!(matches!(interpret("status & tags", None), Reply::Chat(_)));
    }

    #[test]
    fn conditions_read_and_compare_exactly() {
        let c = |read, op: &str, value: &str| Cond {
            read,
            op: op.into(),
            value: value.into(),
            then: vec![],
            otherwise: vec![],
        };
        let bal = c(Read::Balance("savings".into()), ">", "1");
        let status = json!({"wallets": [{"name": "spare", "balance_eth": "9"},
                                        {"name": "savings", "balance_eth": "1.000000000000000001"}]});
        let got = bal.read.value(&status).unwrap();
        assert!(bal.holds(&got).unwrap());
        assert!(!bal.holds("1").unwrap());
        assert!(
            c(Read::Balance("x".into()), "<=", "0.5")
                .holds("0.5")
                .unwrap()
        );
        assert!(bal.holds("lots").is_err());
        let left = c(Read::WeeklyLeft("rahul".into()), "<", "0.1");
        let caps = json!({"caps": {"payees": [{"weekly_left_eth": null}]}});
        assert_eq!(
            left.read.value(&caps),
            Err("rahul has no weekly cap".into())
        );
        // An insight's *_gwei cell is read in ETH; a count as itself.
        let sql = Read::Sql("SELECT ...".into());
        let rows = |col: &str, v: Value| json!({"columns": [col], "rows": [[v]]});
        assert_eq!(
            sql.value(&rows("spent_gwei", json!(1_500_000_000)))
                .unwrap(),
            "1.500000000"
        );
        assert_eq!(sql.value(&rows("n", json!(3))).unwrap(), "3");
    }

    #[test]
    fn one_prompt_can_hold_several_requests() {
        let Reply::Sequence(steps) = interpret(
            "add payee rahul 0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC tx cap 5 eth 500 usdc 500 usdt then pay rahul 2",
            Some("savings"),
        ) else {
            panic!()
        };
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].request["changes"][0]["tx_cap"], "5");
        assert_eq!(
            steps[0].request["changes"][0]["address"],
            "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC"
        );
        assert_eq!(steps[1].request["payees"], json!(["rahul"]));
        assert!(matches!(
            interpret("pay vinay 1; caps", Some("savings")),
            Reply::Chat(_)
        ));
    }

    #[test]
    fn activity_reads() {
        assert!(is_command("activity in new"));
        assert!(is_command("incoming since 7d last 5 with rahul"));
        // Words the mock would drop go to the model.
        assert!(!is_command("incoming payments this week"));
        assert!(!is_command("activity last week"));
        assert_eq!(
            interpret(
                "activity in new wallet savings with rahul since 7d last 5",
                None
            ),
            Reply::Submit(
                json!({"intent": "activity", "direction": "in", "unsynced": true,
                "wallets": ["savings"], "counterparty": "rahul", "since": "7d", "limit": 5})
            )
        );
        assert_eq!(
            interpret("incoming from rahul", None),
            Reply::Submit(
                json!({"intent": "activity", "direction": "in", "counterparty": "rahul"})
            )
        );
        assert_eq!(
            interpret("activity", None),
            Reply::Submit(json!({"intent": "activity"}))
        );
    }

    // regression: policy-engine D224
    #[test]
    fn filters_keep_names_separate_from_dates_counts_and_formats() {
        use LogFormat::{Csv, Json, Rows};
        let log = |txt,
                   expected_format,
                   expected_limit,
                   expected_tags: &[&str],
                   expected_payee: Option<&str>| {
            let Some(Reply::Query(Query::Log {
                since,
                month,
                limit,
                format,
                tags,
                payee,
                ..
            })) = slash(txt, None)
            else {
                panic!("expected a log query for {txt}");
            };
            assert_eq!(since, None);
            assert_eq!(month.as_deref(), expected_payee.map(|_| "2026-06"));
            assert_eq!(format, expected_format);
            assert_eq!(limit, expected_limit);
            assert_eq!(tags, expected_tags);
            assert_eq!(payee.as_deref(), expected_payee);
        };
        log(
            "/history 2026-06 tag 123 to 5",
            Rows,
            0,
            &["123"],
            Some("5"),
        );
        log(
            "/export history tag json csv",
            Csv,
            MAX_LOG_ROWS,
            &["json"],
            None,
        );
        log(
            "/export json 5 tag rent tag food",
            Json,
            5,
            &["rent", "food"],
            None,
        );

        for typed in [
            "/history tag",
            "/history 7d 2026-06",
            "/history 0",
            "/export csv json",
            "/export to",
            "/activity in out",
            "/incoming out",
            "/activity last 0",
            "/activity since banana",
            "/activity with bob from alice",
        ] {
            assert!(
                matches!(slash(typed, None), Some(Reply::Chat(_))),
                "{typed}"
            );
        }
    }

    #[test]
    fn tags_history_and_pending() {
        assert_eq!(
            interpret("pay vinay 0.01 tag rent tag Home", Some("savings")),
            // One tag per payment (D91): the first one named is the suggestion.
            Reply::Submit(
                json!({"intent":"pay","payer":"savings","payees":["vinay"],"amounts":["0.01"],"tags":["rent"]})
            )
        );
        let Reply::Query(Query::Log {
            month,
            since,
            tags,
            payee,
            ..
        }) = interpret("history 2026-06 tag rent to vinay", None)
        else {
            panic!()
        };
        assert_eq!(
            (month.as_deref(), since, tags, payee.as_deref()),
            (
                Some("2026-06"),
                None,
                vec!["rent".to_string()],
                Some("vinay")
            )
        );
        assert!(matches!(
            interpret("history 7d", None),
            Reply::Query(Query::Log { since: Some(s), month: None, .. }) if s == "7d"
        ));
        assert_eq!(
            interpret("clear pending", None),
            Reply::Submit(json!({"intent": "tx_control", "action": "clear_pending"}))
        );
        assert!(is_command("clear pending") && is_command("remove tag rent"));
        assert_eq!(
            interpret(
                "pay vinay 0.01, rahul 0.02 and 0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC 1",
                Some("savings")
            ),
            Reply::Submit(
                json!({"intent":"pay","payer":"savings","payees":["vinay","rahul","0x3c44cdddb6a900fa2b585dd299e03d12fa4293bc"],"amounts":["0.01","0.02","1"]})
            )
        );
        // The mode decides who is paid when one payment fails: never the model's call.
        assert!(is_command("batch mode b.2"));
        assert!(is_command("speed up 0xAb"));
        assert_eq!(
            interpret("speed up 0xAb", None),
            Reply::Submit(json!({"intent": "tx_control", "action": "speed_up", "target": "0xAb"}))
        );
        assert_eq!(
            interpret("cancel 0xAb", None),
            Reply::Submit(json!({"intent": "tx_control", "action": "cancel", "target": "0xAb"}))
        );
        assert_eq!(
            interpret("watchdog off", None),
            Reply::Submit(json!({"intent": "preferences", "watchdog": false}))
        );
        assert_eq!(
            interpret("tor chain off", None),
            Reply::Submit(json!({"intent": "preferences", "tor": false}))
        );
        assert!(is_command("tor chain on"));
        // D139: how far a speed-up may raise the fee.
        assert_eq!(
            interpret("speedup limit express", None),
            Reply::Submit(json!({"intent": "preferences", "speedup_limit": "express"}))
        );
        assert!(is_command("speedup limit economy"));
        assert!(!is_command("speedup limit turbo"));
        assert_eq!(
            interpret("batch mode b.2", None),
            Reply::Submit(json!({"intent": "preferences", "batch_mode": "B.2"}))
        );
        assert!(is_command("recurring method ask"));
        assert_eq!(
            interpret("recurring method 7702", None),
            Reply::Submit(json!({"intent": "preferences", "recurring_method": "7702"}))
        );
    }

    #[test]
    fn questions_become_queries_and_the_rest_is_chat() {
        assert_eq!(interpret("caps", None), Reply::Query(Query::Caps));
        let Reply::Query(Query::Sql { sql }) =
            interpret("how much did I spend this week to vinay on rent", None)
        else {
            panic!()
        };
        assert!(sql.contains("payee_name = 'vinay'") && sql.contains("tag_id = 'rent'"));
        // A name that could break out of the string is left out of the SQL.
        let Reply::Query(Query::Sql { sql }) = interpret("how much did I spend to x'or'1", None)
        else {
            panic!()
        };
        assert!(!sql.contains("x'"));
        assert!(matches!(
            interpret("pay vinay", Some("savings")),
            Reply::Chat(_)
        ));
        assert!(matches!(interpret("pay vinay 0.1", None), Reply::Chat(_)));
        // D187: USDC after the amount, attached or not, in either order.
        for typed in [
            "pay vinay 5 usdc",
            "pay 5usdc to vinay",
            "pay vinay 5 USDC from savings",
        ] {
            assert_eq!(
                interpret(typed, Some("savings")),
                Reply::Submit(
                    json!({"intent": "pay", "payer": "savings", "payees": ["vinay"],
                    "amounts": ["5"], "assets": ["USDC"]})
                ),
                "{typed}"
            );
        }
        for cmd in [
            "allow reads",
            "Set Password",
            "add wallet s /k",
            "help",
            "help pay",
        ] {
            assert!(is_command(cmd), "{cmd}");
        }
        for text in ["please allow reads for me", "pay vinay 0.01"] {
            assert!(!is_command(text), "{text}");
        }
        assert_eq!(interpret("what's the weather", None), Reply::Unknown);
        assert_eq!(
            interpret("pay vinay 0.01 & what's the weather", Some("savings")),
            Reply::Unknown
        );
        assert_eq!(
            interpret("add wallet savings /tmp/Key", None),
            Reply::AddWallet {
                name: "savings".into(),
                path: "/tmp/Key".into()
            }
        );
    }

    // regression: policy engine D226 D227
    #[test]
    fn key_management_commands_name_only_the_wallet() {
        for (typed, action) in [
            ("lock wallet savings", "lock"),
            ("unlock wallet savings", "unlock"),
            ("move out of savings", "move_out"),
            ("add ledger savings", "add_ledger"),
        ] {
            assert!(is_command(typed), "{typed}");
            assert_eq!(
                interpret(typed, None),
                Reply::Submit(json!({"intent": "wallet", "action": action, "name": "savings"})),
                "{typed}"
            );
        }
    }

    #[test]
    fn mandates_commands() {
        assert_eq!(interpret("mandates", None), Reply::Query(Query::Mandates));
        assert_eq!(
            interpret("pause mandate 3", Some("savings")),
            Reply::Submit(
                json!({"intent": "mandate", "payer": "savings", "action": "pause", "mandates": ["#3"]})
            )
        );
        assert_eq!(
            interpret("resume mandate #3 pay missed from main", Some("savings")),
            Reply::Submit(
                json!({"intent": "mandate", "payer": "main", "action": "resume",
                                 "mandates": ["#3"], "pay_missed": true})
            )
        );
        assert_eq!(
            interpret("revoke mandates", Some("savings")),
            Reply::Submit(json!({"intent": "mandate", "payer": "savings", "action": "revoke"}))
        );
        let Reply::Submit(v) = interpret(
            "every week pay vinay 0.01 4 times start 2026-12-01",
            Some("savings"),
        ) else {
            panic!()
        };
        assert_eq!(
            v,
            json!({"intent": "recurring", "payer": "savings", "payees": ["vinay"],
                   "amounts": ["0.01"], "starts": ["2026-12-01"], "every": ["week"],
                   "counts": [4], "caps": ["0.01"]})
        );
        assert_eq!(today().len(), 10);
        assert!(is_command("cancel mandate 2"));
        let Reply::Submit(v) = interpret(
            "every day pay vinay 0.01 9 times start 2026-12-01 by deposit deposit 2 align 3 skip missed",
            Some("savings"),
        ) else {
            panic!()
        };
        assert_eq!(
            (
                &v["method"],
                &v["deposit_cycles"],
                &v["align_days"],
                &v["skip_missed"]
            ),
            (&json!("batch_payer"), &json!(2), &json!(3), &json!(true))
        );
        assert_eq!(
            interpret("fund deposit 0.1 from main", Some("savings")),
            Reply::Submit(
                json!({"intent": "deposit", "payer": "main", "action": "fund",
                                 "deposit": "0.1"})
            )
        );
        assert_eq!(
            interpret("withdraw all and gas", Some("savings")),
            Reply::Submit(
                json!({"intent": "deposit", "payer": "savings", "action": "withdraw",
                                 "amount": "all", "sweep_gas": true})
            )
        );
        assert_eq!(
            interpret("withdraw 0.5", Some("savings")),
            Reply::Submit(
                json!({"intent": "deposit", "payer": "savings", "action": "withdraw",
                                 "amount": "0.5", "sweep_gas": false})
            )
        );
        assert!(is_command("rotate executor") && is_command("calibrate"));
    }

    #[test]
    fn networks_and_rpcs() {
        assert_eq!(
            interpret("network Ephemery", None),
            Reply::Submit(json!({"intent": "network", "action": "use", "network": "ephemery"}))
        );
        assert_eq!(interpret("rpcs", None), Reply::Networks);
        assert_eq!(
            interpret("rpc add ephemery our node https://Node.example/KeY", None),
            Reply::Submit(
                json!({"intent": "network", "action": "add_rpc", "network": "ephemery",
                                 "rpc": "our node", "url": "https://Node.example/KeY"})
            )
        );
        assert_eq!(
            interpret("rpc use our node", None),
            Reply::Submit(json!({"intent": "network", "action": "use", "rpc": "our node"}))
        );
        assert_eq!(
            interpret("rpc remove ours", None),
            Reply::Submit(json!({"intent": "network", "action": "remove_rpc", "rpc": "ours"}))
        );
        assert!(matches!(
            interpret("rpc add sepolia https://x", None),
            Reply::Chat(_)
        ));
        for cmd in [
            "rpc add sepolia k https://x/KEY",
            "rpc whatever https://x/KEY",
            "rpcs",
            "network hoodi",
        ] {
            assert!(is_command(cmd), "{cmd}");
        }
    }

    /// The typed commands that were `admin` ops build the intents a prompt would (D135).
    #[test]
    fn typed_commands_build_intents() {
        for (typed, want) in [
            (
                "set password",
                json!({"intent": "settings", "action": "change_password"}),
            ),
            (
                "allow reads",
                json!({"intent": "settings", "action": "allow_reads"}),
            ),
            (
                "deny reads",
                json!({"intent": "settings", "action": "deny_reads"}),
            ),
            (
                "batch mode ask",
                json!({"intent": "preferences", "batch_mode": "ask"}),
            ),
            (
                "watchdog on",
                json!({"intent": "preferences", "watchdog": true}),
            ),
            (
                "remove tag rent",
                json!({"intent": "directory", "changes": [{"change": "tag_remove", "name": "rent"}]}),
            ),
            (
                "speed up",
                json!({"intent": "tx_control", "action": "speed_up", "target": "stuck"}),
            ),
            (
                "cancel",
                json!({"intent": "tx_control", "action": "cancel", "target": "stuck"}),
            ),
            (
                "cancel mandate 2",
                json!({"intent": "mandate", "payer": "savings", "action": "cancel", "mandates": ["#2"]}),
            ),
            (
                "rotate executor",
                json!({"intent": "deposit", "payer": "savings", "action": "rotate"}),
            ),
            (
                "fund gas 0.01 deposit 0.1",
                json!({"intent": "deposit", "payer": "savings", "action": "fund", "deposit": "0.1", "gas": "0.01"}),
            ),
            (
                "calibrate",
                json!({"intent": "network", "action": "calibrate"}),
            ),
        ] {
            let got = submitted(typed);
            assert_eq!(got, want, "{typed}");
            // What the wallet adds when it sends it (`stamp`), then the engine's parser.
            let mut stamped = got;
            stamped["requested_at"] = json!(1);
            if stamped["intent"] == "network" {
                stamped["network"] = json!("anvil");
            }
            policy_engine::input::parse(&stamped.to_string())
                .unwrap_or_else(|e| panic!("{typed}: {e:#}"));
        }
        // A settings change is never one of several requests.
        assert!(matches!(
            interpret("allow reads; pay vinay 1", Some("savings")),
            Reply::Chat(m) if m.contains("on its own")
        ));
        assert!(matches!(
            interpret("pay vinay 1 & deny reads", Some("savings")),
            Reply::Chat(m) if m.contains("on its own")
        ));
    }
}
