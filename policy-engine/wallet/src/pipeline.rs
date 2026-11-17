//! The mock pipeline. `interpret` turns what the user typed into one thing to do with fixed
//! rules. It answers first; what it doesn't understand (`Unknown`, or a `Chat` hint) goes to
//! the real pipeline child when one runs (`helper.rs`, docs/PIPELINE-STDIO.md), whose
//! replies take the same shapes (`reply.rs`).
//!
//! What the engine answers never comes back here: query rows go to the user only.

use engine_proto::{Admin, LogFormat, MAX_LOG_ROWS, Query, Step};
use serde_json::{Value, json};

#[derive(Debug, PartialEq)]
pub enum Reply {
    /// Something to tell the user: from the mock, a hint on what to say instead.
    Chat(String),
    /// The mock didn't understand it at all.
    Unknown,
    /// A `table::table` text (help), drawn as a table.
    Table(String),
    /// A pipeline output for the engine: any intent (docs/PIPELINE-OUTPUT.md section 3).
    Submit(Value),
    /// Several pipeline outputs from one prompt that depend on each other, run in order by
    /// the engine under one lock.
    Sequence(Vec<Step>),
    /// The prompt's plan: independent requests sent one after another (one `submit` each,
    /// sharing meta 200, the prompt's id), and conditions that pick which ones go.
    Plan(Vec<Item>),
    Query(Query),
    Admin(Admin),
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
            Read::Sql(sql) => json!({"intent": "insight", "sql": sql}),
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
        "send, request, several at once",
        &[
            ("pay vinay 0.01 [tag rent]", "one payment"),
            (
                "pay vinay 0.01 and rahul 0.02",
                "several (you pick the batching mode)",
            ),
            ("pay alice.eth 0.01", "to an ENS name (Sepolia)"),
            ("request 0.5 from alice", "ask someone to pay you"),
            (
                "requests",
                "your requests; mark request 3 paid, cancel request 3",
            ),
            (
                "add payee rahul 0x… tx cap 5; pay rahul 2",
                "several steps, in order (; or then)",
            ),
        ],
    ),
    (
        "recurring",
        "repeating payments and mandates",
        &[
            (
                "recurring every week pay vinay 0.01 4 times",
                "a schedule (you pick how it is paid)",
            ),
            (
                "… [start 2026-12-01] [from savings]",
                "when it starts, which wallet",
            ),
            ("mandates", "your schedules"),
            ("pause | resume | cancel mandate 3", "change one"),
            ("fund [deposit 0.1] [gas 0.01]", "top up a deposit"),
            ("withdraw [0.1|all] [and gas]", "take a deposit back"),
        ],
    ),
    (
        "contacts",
        "payees, caps and tags",
        &[
            ("add payee vinay 0x… [weekly cap 0.5]", "save a payee"),
            ("set vinay tx cap 0.1", "change a cap (none removes it)"),
            ("remove payee vinay", "forget a payee"),
            ("add tag rent / remove tag rent", "manage tags"),
            ("link rahul to rent / unlink rahul", "a payee's usual tag"),
        ],
    ),
    (
        "history",
        "payments, spending, stuck transactions",
        &[
            (
                "history [7d|2026-06] [tag rent] [to vinay]",
                "past payments",
            ),
            ("how much did I spend this week", "a total"),
            ("tx 0x…", "one payment in full"),
            (
                "export history [7d] [tag rent] [csv|json]",
                "save payments to a file in ~/wallet-exports",
            ),
            ("pending / clear pending", "payments not mined yet"),
            ("speed up 0x… / cancel 0x…", "a stuck payment"),
        ],
    ),
    (
        "settings",
        "wallets, network, passwords",
        &[
            (
                "add wallet savings [~/.foundry/keystores/savings]",
                "add a wallet",
            ),
            ("network sepolia|ephemery|hoodi|anvil", "switch network"),
            ("use wallet travel", "default wallet, this session"),
            ("/prefs or F6", "every preference in one card"),
            ("rpcs / rpc add <network> <name> <url>", "RPC providers"),
            ("batch mode B|ask", "saved batching mode (policy password)"),
            (
                "recurring method 7702|batch_payer|ask",
                "saved recurring method (policy password)",
            ),
            ("set password", "change the policy password"),
            ("allow reads / deny reads", "let the pipeline read balances"),
            ("watchdog on|off", "ask about stuck payments"),
        ],
    ),
    (
        "files",
        "attachments",
        &[
            (
                "Ctrl+O or attach ~/invoice.pdf",
                "the pipeline checks and reads it; a payment it names stores it",
            ),
            ("Ctrl+D or detach", "forget the attached files"),
            (
                "safety easy|medium|hard",
                "how strict the document checks are",
            ),
        ],
    ),
    (
        "models",
        "the pipeline's models, guided setup",
        &[
            ("model", "show the model settings"),
            (
                "model pllm|qllm local:<m> | remote[:<endpoint>]:<m>",
                "the Planner's or the Extractor's model",
            ),
            ("model pllm|qllm fallback none|<same>", "a fallback model"),
            (
                "model pllm|qllm on_fail auto|ask|off",
                "when the fallback is used",
            ),
            ("model remote <name> url <https-url>", "a remote endpoint"),
            ("model remote <name> key", "its key (typed hidden)"),
            ("model local host <url>", "where the local models run"),
            ("model ping [pllm|qllm] [fallback]", "test a model"),
            ("setup models", "the model wizard again"),
            ("onboard", "guided setup"),
        ],
    ),
];

/// The `help` text: the topics, or one topic's commands, as a table.
pub fn help(topic: Option<&str>) -> String {
    let table = |title: &str, header: &[&str], rows: Vec<Vec<String>>| {
        crate::table::table(title, header, rows).unwrap_or_default()
    };
    match topic.and_then(|t| TOPICS.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(t))) {
        Some((name, _, cmds)) => table(
            &format!("Help: {name}"),
            &["Type", "To"],
            cmds.iter()
                .map(|(c, w)| {
                    let command = if c.starts_with("Ctrl+O") {
                        c.replace("attach ", "/attach ")
                    } else if c.starts_with("Ctrl+D") {
                        c.replace("detach", "/detach")
                    } else if c.starts_with('…') {
                        c.to_string()
                    } else {
                        format!("/{}", c.replace(" / ", " /"))
                    };
                    vec![command, w.to_string()]
                })
                .collect(),
        ),
        None => {
            let mut t = table(
                "Help",
                &["Topic", "Covers", "For example"],
                (TOPICS.iter())
                    .map(|(n, what, cmds)| {
                        let example = if *n == "files" {
                            cmds[0].0.replace("attach ", "/attach ")
                        } else {
                            format!("/{}", cmds[0].0)
                        };
                        vec![n.to_string(), what.to_string(), example]
                    })
                    .collect(),
            );
            t += "\n\n/help <topic> lists its commands · / lists the quick ones · ? lists the keys";
            t
        }
    }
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
            | ["clear", "pending"]
            | ["batch", "mode", _]
            | ["recurring", "method", _]
            | ["speed", "up", _]
            | ["cancel", _]
            | ["watchdog", "on" | "off"]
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
            | ["network", _]
            | ["rpcs" | "networks"]
            // Anything about providers stays local: a URL may hold an API key.
            | ["rpc", ..]
            | ["recent" | "context"]
            | ["responses", ..]
            | ["onboard", ..]
            // Model settings: a key or URL never goes to a model.
            | ["model", ..]
            | ["setup", "models"]
    ) || lower.starts_with('{')
}

pub fn interpret(text: &str, default_payer: Option<&str>) -> Reply {
    // Independent parts: one submit each, sharing a prompt id (meta 200, D91).
    if text.contains(" & ") {
        let mut parts = Vec::new();
        for p in text.split(" & ").map(str::trim).filter(|p| !p.is_empty()) {
            match one(p, default_payer) {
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
        return one(text, default_payer);
    }
    let mut steps = Vec::new();
    for p in parts {
        match one(p, default_payer) {
            Reply::Submit(request) => steps.push(Step {
                request,
                attachments: vec![],
            }),
            Reply::Unknown => return Reply::Unknown,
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

/// A leading slash asks the local parser to handle an explicit command.
pub fn slash(text: &str, default_payer: Option<&str>) -> Option<Reply> {
    let command = text.strip_prefix('/')?;
    let reply = interpret(command, default_payer);
    if is_command(command) {
        return Some(reply);
    }
    match &reply {
        Reply::Unknown => None,
        Reply::Chat(message) if message == "I didn't get that. Try /help." => None,
        _ => Some(reply),
    }
}

fn one(text: &str, default_payer: Option<&str>) -> Reply {
    let lower = text.trim().to_lowercase();
    let w: Vec<&str> = lower.split_whitespace().collect();
    // Original spelling, for addresses and paths.
    let orig: Vec<&str> = text.split_whitespace().collect();
    if text.trim_start().starts_with('{') {
        return match serde_json::from_str(text) {
            Ok(v) => Reply::Submit(v),
            Err(e) => Reply::Chat(format!("not a JSON object: {e}")),
        };
    }
    match w.as_slice() {
        [] => Reply::Chat(String::new()),
        ["status"] => Reply::Submit(json!({"intent": "status"})),
        ["status", sections @ ..] => {
            Reply::Submit(json!({"intent": "status", "sections": sections}))
        }
        ["link", payee, "to", tag] => {
            config(json!({"change": "tag_link", "payee": payee, "tag": tag}))
        }
        ["unlink", payee] => config(json!({"change": "tag_unlink", "payee": payee})),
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
            if let Some(c) = after(&w, &["weekly", "cap"]) {
                change["weekly_cap"] = json!(c);
            }
            if let Some(c) = after(&w, &["tx", "cap"]) {
                change["tx_cap"] = json!(c);
            }
            config(change)
        }
        ["set", name, kind @ ("weekly" | "tx"), "cap", rest @ ..] => {
            let value = rest.iter().find(|t| **t != "to");
            match value {
                Some(v) => config(
                    json!({"change": "payee_set_cap", "name": name, format!("{kind}_cap"): v}),
                ),
                None => Reply::Chat("Set it to what? An amount in ETH, or none.".into()),
            }
        }
        ["remove", "payee", name] => config(json!({"change": "payee_remove", "name": name})),
        ["add", "tag", name] => config(json!({"change": "tag_add", "name": name})),
        ["remove", "tag", name] => Reply::Admin(Admin::TagRemove {
            name: name.to_string(),
        }),
        ["tags"] => Reply::Query(Query::Tags),
        ["pending"] => Reply::Query(Query::Pending),
        ["clear", "pending"] => Reply::Admin(Admin::ClearPending),
        ["batch", "mode", m] => Reply::Admin(Admin::BatchMode {
            mode: m.to_uppercase(),
        }),
        ["recurring", "method", m] => Reply::Admin(Admin::RecurringMethod {
            method: m.to_string(),
        }),
        ["speed", "up", _] => Reply::Admin(Admin::SpeedUp {
            hash: orig[2].to_string(),
        }),
        ["cancel", _] => Reply::Admin(Admin::Cancel {
            hash: orig[1].to_string(),
        }),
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
                return Reply::Chat("From which wallet? Say: pause mandate 3 from savings".into());
            };
            let Ok(id) = id.trim_start_matches('#').parse::<u64>() else {
                return Reply::Chat("Which mandate? Its number, from `mandates`.".into());
            };
            let payer = payer.to_string();
            Reply::Admin(match *verb {
                "pause" => Admin::MandatePause { payer, id },
                "resume" => Admin::MandateResume {
                    payer,
                    id,
                    pay_missed: w.contains(&"missed"),
                },
                _ => Admin::MandateCancel { payer, id },
            })
        }
        ["fund", ..] | ["withdraw", ..] | ["rotate", "executor", ..] => {
            let Some(payer) = after(&w, &["from"]).or(default_payer) else {
                return Reply::Chat("From which wallet? Say: fund deposit 0.1 from savings".into());
            };
            let payer = payer.to_string();
            let amount = |k: &str| after(&w, &[k]).filter(|t| is_amount(t)).map(str::to_string);
            Reply::Admin(match w[0] {
                "fund" => {
                    let (deposit, gas) = (amount("deposit"), amount("gas"));
                    if deposit.is_none() && gas.is_none() {
                        return Reply::Chat("How much? Say: fund deposit 0.1 gas 0.01".into());
                    }
                    Admin::RecurringFund {
                        payer,
                        deposit: deposit.unwrap_or_default(),
                        gas: gas.unwrap_or_default(),
                    }
                }
                "withdraw" => Admin::RecurringWithdraw {
                    payer,
                    amount: w.get(1).filter(|t| is_amount(t)).map(|t| t.to_string()),
                    sweep_gas: w.contains(&"gas"),
                },
                _ => Admin::RecurringRotate { payer },
            })
        }
        ["calibrate"] => Reply::Admin(Admin::Calibrate),
        ["network", n] => Reply::Admin(Admin::NetworkUse {
            network: n.to_string(),
        }),
        ["rpcs" | "networks"] => Reply::Networks,
        // The URL keeps its spelling (a key is case-sensitive); the name may have spaces.
        ["rpc", "add", network, name @ .., _url] if !name.is_empty() => {
            Reply::Admin(Admin::RpcAdd {
                network: network.to_string(),
                name: name.join(" "),
                url: orig[orig.len() - 1].to_string(),
            })
        }
        ["rpc", "add", ..] => Reply::Chat("Say: rpc add <network> <name> <url>".into()),
        ["rpc", verb @ ("use" | "remove"), name @ ..] if !name.is_empty() => {
            let name = name.join(" ");
            Reply::Admin(match *verb {
                "use" => Admin::RpcUse {
                    network: None,
                    name,
                },
                _ => Admin::RpcRemove {
                    network: None,
                    name,
                },
            })
        }
        ["rpc", ..] => Reply::Chat("Say: rpc use <name> (see rpcs)".into()),
        ["revoke", "mandates", ..] => match after(&w, &["from"]).or(default_payer) {
            Some(p) => Reply::Admin(Admin::MandateRevoke {
                payer: p.to_string(),
            }),
            None => Reply::Chat("From which wallet? Say: revoke mandates from savings".into()),
        },
        ["watchdog", on @ ("on" | "off")] => Reply::Admin(Admin::Watchdog { on: *on == "on" }),
        ["tx", _] => Reply::Query(Query::Tx {
            hash: orig[1].to_string(),
        }),
        ["history", rest @ ..] => history(rest),
        // Saved to a file by the wallet (`export.rs`), never by a model: the engine writes the CSV.
        ["export", "history", rest @ ..] => export(rest),
        ["export", ..] => {
            Reply::Chat("Say: export history [7d|2026-06] [tag rent] [to vinay] [csv|json]".into())
        }
        ["add", "wallet", name, _path] => Reply::AddWallet {
            name: name.to_string(),
            path: orig[3].to_string(),
        },
        // The `wallet` intent (D105): only the name; the file is picked on the engine's prompt.
        ["add", "wallet", name] => {
            Reply::Submit(json!({"intent": "wallet", "action": "add", "name": name}))
        }
        ["caps" | "limits"] => Reply::Query(Query::Caps),
        ["payees" | "wallets" | "directory"] => Reply::Query(Query::Directory),
        // Contacts with their linked tags and caps, in one table.
        ["contacts"] => Reply::Submit(json!({"intent": "status", "sections": ["payees", "caps"]})),
        ["set", "password"] => Reply::Admin(Admin::PasswordSet),
        ["allow", "reads"] => Reply::Admin(Admin::PipelineAllow),
        ["deny", "reads"] => Reply::Admin(Admin::PipelineDeny),
        _ if lower.contains("spen") || lower.starts_with("how much") => spent(&w),
        _ => Reply::Unknown,
    }
}

fn config(change: Value) -> Reply {
    Reply::Submit(json!({"intent": "config", "changes": [change]}))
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

/// `history [5] [7d|2026-06|2026-06-01] [tag rent] [to vinay]`: a bare number of up to three
/// digits is how many of the latest payments to show.
fn history(w: &[&str]) -> Reply {
    log_query(w, LogFormat::Rows)
}

/// `export history [the history filters] [csv|json]`: CSV unless `json` is named, and up to
/// `MAX_LOG_ROWS` payments unless a count is given.
fn export(w: &[&str]) -> Reply {
    let format = if w.contains(&"json") {
        LogFormat::Json
    } else {
        LogFormat::Csv
    };
    let rest: Vec<&str> = w
        .iter()
        .copied()
        .filter(|t| !matches!(*t, "csv" | "json"))
        .collect();
    let Reply::Query(Query::Log {
        since,
        until,
        month,
        tags,
        payee,
        status,
        limit,
        ..
    }) = log_query(&rest, format)
    else {
        unreachable!("log_query answers a log query")
    };
    Reply::Query(Query::Log {
        since,
        until,
        month,
        tags,
        payee,
        status,
        limit: if limit == 0 { MAX_LOG_ROWS } else { limit },
        format,
    })
}

fn log_query(w: &[&str], format: LogFormat) -> Reply {
    let count = |t: &&&str| t.len() <= 3 && t.bytes().all(|b| b.is_ascii_digit());
    let limit = w
        .iter()
        .find(count)
        .and_then(|t| t.parse().ok())
        .unwrap_or(0);
    let when = w
        .iter()
        .find(|t| t.starts_with(|c: char| c.is_ascii_digit()) && !count(t));
    let month = when.filter(|t| t.len() == 7 && t.as_bytes()[4] == b'-');
    Reply::Query(Query::Log {
        since: when.filter(|_| month.is_none()).map(|t| t.to_string()),
        until: None,
        month: month.map(|t| t.to_string()),
        tags: tags(w),
        payee: after(w, &["to"]).map(str::to_string),
        status: None,
        limit,
        format,
    })
}

/// The slash commands: the name, what it stands for, and what it shows. They are answered
/// by the engine at once and never reach a model. An empty second field is the wallet's own.
pub const SLASH: &[(&str, &str, &str)] = &[
    ("/pay", "", "send a payment: /pay vinay 0.01"),
    ("/request", "", "ask for payment: /request 0.5 from alice"),
    (
        "/recurring",
        "",
        "create a schedule: /recurring every 3 days pay vinay 0.01 10 times",
    ),
    ("/add", "", "add a payee, tag or wallet"),
    ("/set", "", "set a cap or password"),
    ("/remove", "", "remove a payee or tag"),
    ("/attach", "", "attach a file to the next payment"),
    ("/detach", "", "drop attached files"),
    ("/panel", "", "show or hide the side panel"),
    ("/use", "", "choose the paying wallet: /use wallet travel"),
    (
        "/balance",
        "status wallets",
        "your wallets and their balances",
    ),
    ("/caps", "caps", "spending caps and what is left this week"),
    (
        "/contacts",
        "contacts",
        "saved contacts with their tags and caps",
    ),
    (
        "/history",
        "history",
        "latest payments (/history 5 for the last five)",
    ),
    (
        "/export",
        "export history",
        "save your payments to a CSV file (/export json for JSON)",
    ),
    ("/tags", "tags", "your tags and how often each is used"),
    ("/pending", "pending", "payments not mined yet"),
    ("/requests", "requests", "payment requests you sent"),
    ("/status", "status", "everything at once"),
    ("/home", "", "balance, today and this week, charts (F1)"),
    ("/chat", "", "back to the conversation"),
    ("/chart", "", "spending per day and per tag, in the chat"),
    ("/clear", "", "clear the chat (the model forgets it too)"),
    ("/wallet", "", "pick the default wallet for this session"),
    ("/prefs", "", "your preferences in one card (F6)"),
    (
        "/mouse",
        "",
        "/mouse off to select text, /mouse on for hover and wheel",
    ),
    (
        "/debug",
        "",
        "show the pipeline's JSON and SQL (/debug on or off)",
    ),
    ("/help", "help", "every command"),
    ("/quit", "", "leave the wallet"),
];

/// The slash commands starting with what was typed (`/` lists them all).
pub fn complete(typed: &str) -> Vec<&'static (&'static str, &'static str, &'static str)> {
    let typed = typed.to_lowercase();
    SLASH
        .iter()
        .filter(|(n, _, _)| n.starts_with(&typed))
        .collect()
}

/// What the wallet answers without the model: a slash command, or a plain phrase such as
/// "balance", "my contacts" or "last 5 transactions". The command to interpret, or None.
pub fn quick(text: &str) -> Option<String> {
    let lower = text.trim().to_lowercase();
    let lower = lower.trim_end_matches(['?', '.', '!']);
    if let Some(rest) = lower.strip_prefix('/') {
        let mut w = rest.split_whitespace();
        let name = format!("/{}", w.next()?);
        let args: Vec<&str> = w.collect();
        let (_, typed, _) = SLASH.iter().find(|(n, t, _)| *n == name && !t.is_empty())?;
        return Some(if args.is_empty() {
            typed.to_string()
        } else {
            format!("{typed} {}", args.join(" "))
        });
    }
    let filler = [
        "show", "me", "my", "what's", "whats", "what", "is", "are", "list", "the", "all", "check",
        "see", "view", "get",
    ];
    let w: Vec<&str> = (lower.split_whitespace())
        .filter(|w| !filler.contains(w))
        .collect();
    let nouns = [
        "transactions",
        "transaction",
        "payments",
        "payment",
        "txs",
        "tx",
    ];
    match w.as_slice() {
        ["balance" | "balances"] => Some("status wallets".into()),
        ["contacts" | "contact"] => Some("contacts".into()),
        ["caps" | "limits"] => Some("caps".into()),
        ["last" | "latest", n, rest @ ..]
            if n.len() <= 3
                && n.parse::<u32>().is_ok()
                && rest.iter().all(|r| nouns.contains(r)) =>
        {
            Some(format!("history {n}"))
        }
        _ => None,
    }
}

/// The word after the sequence `seq`, if any.
fn after<'a>(w: &[&'a str], seq: &[&str]) -> Option<&'a str> {
    w.windows(seq.len() + 1)
        .find(|win| win[..seq.len()] == *seq)
        .map(|win| win[seq.len()])
}

fn is_amount(t: &str) -> bool {
    !t.is_empty()
        && t.chars().all(|c| c.is_ascii_digit() || c == '.')
        && t.contains(|c: char| c.is_ascii_digit())
}

fn eth_amount(t: &str) -> Option<&str> {
    let amount = t.strip_suffix("eth").unwrap_or(t);
    is_amount(amount).then_some(amount)
}

/// `pay vinay 0.01 [eth] [from savings]` or `pay 0.01 eth to vinay [from savings]`.
fn pay(w: &[&str], default_payer: Option<&str>) -> Reply {
    let Some(amount) = w.iter().find_map(|t| eth_amount(t)) else {
        return Reply::Chat("How much? Say it in ETH, like 0.01.".into());
    };
    let payer = after(w, &["from"]).or(default_payer);
    // Several payees: "pay vinay 0.01 and rahul 0.02", name then amount each time.
    let body: Vec<&str> = w
        .iter()
        .take_while(|t| !matches!(**t, "from" | "tag"))
        .map(|t| t.trim_end_matches(','))
        .filter(|t| !matches!(*t, "and" | "eth" | "to" | ""))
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
        return Reply::Submit(with_tags(
            json!({"intent": "pay", "payer": payer, "payees": payees, "amounts": amounts}),
            &tags(w),
        ));
    }
    let payee = after(w, &["to"]).or_else(|| {
        w.iter()
            .take_while(|t| **t != "from")
            .find(|t| eth_amount(t).is_none() && !matches!(**t, "eth" | "to" | "tag"))
            .copied()
    });
    match (payee, payer) {
        (None, _) => Reply::Chat("Pay whom?".into()),
        (_, None) => Reply::Chat(
            "From which wallet? Add one first: add wallet <name> <keystore file>".into(),
        ),
        (Some(payee), Some(payer)) => Reply::Submit(with_tags(
            json!({"intent": "pay", "payer": payer, "payees": [payee], "amounts": [amount]}),
            &tags(w),
        )),
    }
}

/// `request 0.5 eth from alice [into savings]`: ask someone to pay the user. The wallet is
/// the one that receives.
fn request(w: &[&str], default_wallet: Option<&str>) -> Reply {
    match after(w, &["from"]) {
        Some(who) => request_from(who, w, default_wallet),
        None => Reply::Chat("From whom? Say: request 0.5 eth from alice".into()),
    }
}

/// The amount and the receiving wallet for a request to `who`.
fn request_from(who: &str, w: &[&str], default_wallet: Option<&str>) -> Reply {
    let Some(amount) = w.iter().find(|t| is_amount(t)) else {
        return Reply::Chat("How much? Say it in ETH, like 0.5.".into());
    };
    let Some(wallet) = after(w, &["into"]).or(default_wallet) else {
        return Reply::Chat(
            "Into which wallet? Add one first: add wallet <name> <keystore file>".into(),
        );
    };
    Reply::Submit(json!({
        "intent": "request",
        "wallet": wallet,
        "counterparty": who,
        "amount": amount,
    }))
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
        return Reply::Chat(
            "From which wallet? Add one first: add wallet <name> <keystore file>".into(),
        );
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
    let window = if w.contains(&"today") {
        "'start of day'"
    } else if w.contains(&"month") {
        "'-30 days'"
    } else if w.contains(&"ever") || w.contains(&"total") {
        "'-100 years'"
    } else {
        "'-7 days'"
    };
    let mut sql = format!(
        "SELECT coalesce(sum(t.amount_gwei), 0) AS total_gwei, count(*) AS payments \
         FROM transactions t WHERE t.status IN ('sent','confirmed') \
         AND t.occurred_at >= unixepoch('now', {window})"
    );
    let safe = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    if let Some(name) = after(w, &["to"]).filter(|n| safe(n)) {
        sql += &format!(" AND t.payee_name = '{name}'");
    }
    if let Some(tag) = after(w, &["on"]).filter(|n| safe(n)) {
        sql +=
            &format!(" AND t.tx_id IN (SELECT tx_id FROM transaction_tags WHERE tag_id = '{tag}')");
    }
    Reply::Query(Query::Sql { sql })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(matches!(interpret("help xyz", None), Reply::Table(t) if t.starts_with("Help\n")));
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
        assert!(matches!(
            slash("/every week pay vinay 0.01 4 times", Some("savings")),
            Some(Reply::Submit(_))
        ));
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
                "add payee vinay 0x70997970C51812dc3A010C7d01b50e0d17dc79C8 weekly cap 0.5",
                json!({"intent":"config","changes":[{"change":"payee_add","name":"vinay",
                    "address":"0x70997970C51812dc3A010C7d01b50e0d17dc79C8","weekly_cap":"0.5"}]}),
            ),
            (
                "set vinay tx cap to none",
                json!({"intent":"config","changes":[{"change":"payee_set_cap","name":"vinay","tx_cap":"none"}]}),
            ),
            (
                "remove payee vinay",
                json!({"intent":"config","changes":[{"change":"payee_remove","name":"vinay"}]}),
            ),
            (
                "add tag rent",
                json!({"intent":"config","changes":[{"change":"tag_add","name":"rent"}]}),
            ),
            ("status", json!({"intent":"status"})),
            (
                "status caps payees",
                json!({"intent":"status","sections":["caps","payees"]}),
            ),
            (
                "link rahul to rent",
                json!({"intent":"config","changes":[{"change":"tag_link","payee":"rahul","tag":"rent"}]}),
            ),
            (
                "unlink rahul",
                json!({"intent":"config","changes":[{"change":"tag_unlink","payee":"rahul"}]}),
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
                "add payee alice Alice.eth weekly cap 1",
                json!({"intent":"config","changes":[{"change":"payee_add","name":"alice",
                    "ens":"Alice.eth","weekly_cap":"1"}]}),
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
            "add payee rahul 0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC tx cap 5 then pay rahul 2",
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
            Reply::Admin(Admin::ClearPending)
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
            Reply::Admin(Admin::SpeedUp {
                hash: "0xAb".into()
            })
        );
        assert_eq!(
            interpret("cancel 0xAb", None),
            Reply::Admin(Admin::Cancel {
                hash: "0xAb".into()
            })
        );
        assert_eq!(
            interpret("watchdog off", None),
            Reply::Admin(Admin::Watchdog { on: false })
        );
        assert_eq!(
            interpret("batch mode b.2", None),
            Reply::Admin(Admin::BatchMode { mode: "B.2".into() })
        );
        assert!(is_command("recurring method ask"));
        assert_eq!(
            interpret("recurring method 7702", None),
            Reply::Admin(Admin::RecurringMethod {
                method: "7702".into()
            })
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

    #[test]
    fn mandates_commands() {
        assert_eq!(interpret("mandates", None), Reply::Query(Query::Mandates));
        assert_eq!(
            interpret("pause mandate 3", Some("savings")),
            Reply::Admin(Admin::MandatePause {
                payer: "savings".into(),
                id: 3
            })
        );
        assert_eq!(
            interpret("resume mandate #3 pay missed from main", Some("savings")),
            Reply::Admin(Admin::MandateResume {
                payer: "main".into(),
                id: 3,
                pay_missed: true
            })
        );
        assert_eq!(
            interpret("revoke mandates", Some("savings")),
            Reply::Admin(Admin::MandateRevoke {
                payer: "savings".into()
            })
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
            Reply::Admin(Admin::RecurringFund {
                payer: "main".into(),
                deposit: "0.1".into(),
                gas: String::new()
            })
        );
        assert_eq!(
            interpret("withdraw all and gas", Some("savings")),
            Reply::Admin(Admin::RecurringWithdraw {
                payer: "savings".into(),
                amount: None,
                sweep_gas: true
            })
        );
        assert_eq!(
            interpret("withdraw 0.5", Some("savings")),
            Reply::Admin(Admin::RecurringWithdraw {
                payer: "savings".into(),
                amount: Some("0.5".into()),
                sweep_gas: false
            })
        );
        assert!(is_command("rotate executor") && is_command("calibrate"));
    }

    #[test]
    fn networks_and_rpcs() {
        assert_eq!(
            interpret("network Ephemery", None),
            Reply::Admin(Admin::NetworkUse {
                network: "ephemery".into()
            })
        );
        assert_eq!(interpret("rpcs", None), Reply::Networks);
        assert_eq!(
            interpret("rpc add ephemery our node https://Node.example/KeY", None),
            Reply::Admin(Admin::RpcAdd {
                network: "ephemery".into(),
                name: "our node".into(),
                url: "https://Node.example/KeY".into(),
            })
        );
        assert_eq!(
            interpret("rpc use our node", None),
            Reply::Admin(Admin::RpcUse {
                network: None,
                name: "our node".into()
            })
        );
        assert_eq!(
            interpret("rpc remove ours", None),
            Reply::Admin(Admin::RpcRemove {
                network: None,
                name: "ours".into()
            })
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
}
