//! Preset commands: what the wallet offers when zkapi-clientd isn't connected (D110). No
//! model reads free text then, and the rule-based phrases turned 15 of 50 test phrases into
//! wrong requests, so the user picks a command from this list and fills its fields: pickers
//! over saved names, or boxes that take only what the field can hold (an amount, a date, an
//! address). Every command becomes the same `Reply` the parser or the model would produce,
//! and the engine checks it the same way.

use engine_proto::{Admin, Query};
use serde_json::{Value, json};

use crate::pipeline::{self, Cond, Item, Read, Reply};

/// The keys a preset screen uses, so this module needs no terminal types.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Up,
    Down,
    Enter,
    Esc,
    Back,
    Char(char),
}

/// Saved names for the pickers, from `query context` (names only).
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Names {
    pub wallets: Vec<String>,
    pub payees: Vec<String>,
    pub tags: Vec<String>,
    pub networks: Vec<String>,
    /// The active network's providers.
    pub rpcs: Vec<String>,
    /// The active network: ENS names are offered on Sepolia only (D106).
    pub network: String,
}

const PINNED: &[&str] = &["sepolia", "ephemery", "hoodi", "anvil"];

impl Names {
    pub fn from_context(c: &Value) -> Names {
        let strs = |v: &Value| -> Vec<String> {
            (v.as_array().into_iter().flatten())
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        };
        let nets = c["networks"].as_array().cloned().unwrap_or_default();
        let active = c["network"].as_str();
        Names {
            wallets: strs(&c["wallets"]),
            payees: (c["payees"].as_array().into_iter().flatten())
                .filter_map(|p| p["name"].as_str())
                .map(str::to_string)
                .collect(),
            tags: strs(&c["tags"]),
            networks: nets
                .iter()
                .filter_map(|n| n["name"].as_str())
                .map(str::to_string)
                .collect(),
            rpcs: (nets.iter())
                .find(|n| n["name"].as_str().is_some_and(|n| Some(n) == active))
                .map(|n| strs(&n["rpcs"]))
                .unwrap_or_default(),
            network: active.unwrap_or_default().to_string(),
        }
    }

    /// Whether a payee may be an ENS name: the engine looks them up on Sepolia only (D106).
    pub fn ens(&self) -> bool {
        self.network == "sepolia"
    }
}

/// `s` as an ENS name, by the engine's rule (`ens::name`, D106): ASCII `.eth` names of
/// lowercase `[a-z0-9-]` labels, 1 to 63 each and no `-` at either end, at most 255 bytes.
fn ens_name(s: &str) -> Option<String> {
    let n = s.trim().to_ascii_lowercase();
    let stem = n.strip_suffix(".eth")?;
    let ok = n.is_ascii()
        && n.len() <= 255
        && !stem.is_empty()
        && stem.split('.').all(|l| {
            (1..=63).contains(&l.len())
                && l.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                && !l.starts_with('-')
                && !l.ends_with('-')
        });
    ok.then_some(n)
}

/// What a field holds, which decides how it is filled and checked.
#[derive(Clone, Copy, Debug, PartialEq)]
enum F {
    /// A saved payee, or a pasted address.
    Payee,
    /// A saved payee only.
    SavedPayee,
    /// A saved payee, or any.
    OptPayee,
    Wallet,
    /// A saved tag, or none.
    Tag,
    SavedTag,
    /// ETH, more than 0.
    Amount,
    /// An amount, or empty for none.
    OptAmount,
    /// An amount, or empty to remove the cap.
    Cap,
    Count,
    OptCount,
    /// YYYY-MM-DD, or empty for today.
    Date,
    Every,
    Currency,
    /// A new payee or tag name.
    Name,
    /// A 0x address.
    Address,
    /// A 0x address or, on Sepolia, an ENS name.
    Recipient,
    Id,
    Hash,
    Network,
    Rpc,
    Period,
    Section,
    Mode,
    OnOff,
    YesNo,
    Path,
    Url,
}

enum Action {
    Build(fn(&[String]) -> Reply),
    /// Check zkapi-clientd again and go back to the model if it answers.
    Retry,
    Quit,
}

struct Preset {
    group: &'static str,
    title: &'static str,
    fields: &'static [(&'static str, F)],
    action: Action,
}

fn pay(payer: &str, payees: &[&str], amounts: &[&str], tag: &str) -> Value {
    let mut r = json!({"intent": "pay", "payer": payer, "payees": payees, "amounts": amounts});
    if !tag.is_empty() {
        r["tags"] = json!(vec![tag; payees.len()]);
    }
    r
}

fn config(change: Value) -> Reply {
    Reply::Submit(json!({"intent": "config", "changes": [change]}))
}

fn recurring(v: &[String], deposit: bool) -> Reply {
    let start = if v[4].is_empty() {
        pipeline::today()
    } else {
        v[4].clone()
    };
    let count: u32 = v[3].parse().unwrap_or(1);
    let mut r = json!({"intent": "recurring", "payer": v[5], "payees": [v[0]],
        "amounts": [v[1]], "starts": [start], "every": [v[2]], "counts": [count],
        "caps": [v[1]]});
    if deposit {
        r["method"] = json!("batch_payer");
        if let Some(Ok(n)) = v.get(6).filter(|c| !c.is_empty()).map(|c| c.parse::<u32>()) {
            r["deposit_cycles"] = json!(n);
        }
    }
    Reply::Submit(r)
}

fn log(v: &[String]) -> Reply {
    let since = match v[0].as_str() {
        "today" => Some("24h".to_string()),
        "all" => None,
        p => Some(p.to_string()),
    };
    Reply::Query(Query::Log {
        since,
        until: None,
        month: None,
        tags: v[2..3].iter().filter(|t| !t.is_empty()).cloned().collect(),
        payee: Some(v[1].clone()).filter(|p| !p.is_empty()),
        status: None,
        limit: 0,
    })
}

fn id(s: &str) -> u64 {
    s.parse().unwrap_or(0)
}

const PAY: &[(&str, F)] = &[
    ("payee", F::Payee),
    ("amount", F::Amount),
    ("currency", F::Currency),
    ("tag", F::Tag),
    ("from wallet", F::Wallet),
];
const RECURRING: &[(&str, F)] = &[
    ("payee", F::Payee),
    ("amount each time", F::Amount),
    ("every", F::Every),
    ("how many times", F::Count),
    ("first payment (YYYY-MM-DD, empty for today)", F::Date),
    ("from wallet", F::Wallet),
];
const MANDATE: &[(&str, F)] = &[("mandate number", F::Id), ("wallet", F::Wallet)];
const PERIOD: &[(&str, F)] = &[
    ("period", F::Period),
    ("to payee", F::OptPayee),
    ("on tag", F::Tag),
];

static PRESETS: &[Preset] = &[
    // Payments.
    Preset {
        group: "Pay",
        title: "Pay someone",
        fields: PAY,
        action: Action::Build(|v| Reply::Submit(pay(&v[4], &[&v[0]], &[&v[1]], &v[3]))),
    },
    Preset {
        group: "Pay",
        title: "Pay two people at once",
        fields: &[
            ("first payee", F::Payee),
            ("first amount", F::Amount),
            ("second payee", F::Payee),
            ("second amount", F::Amount),
            ("currency", F::Currency),
            ("tag", F::Tag),
            ("from wallet", F::Wallet),
        ],
        action: Action::Build(|v| {
            if v[0].eq_ignore_ascii_case(&v[2]) {
                return Reply::Chat("Pick two different payees.".into());
            }
            Reply::Submit(pay(&v[6], &[&v[0], &v[2]], &[&v[1], &v[3]], &v[5]))
        }),
    },
    Preset {
        group: "Pay",
        title: "Pay only if my balance is above an amount",
        fields: &[
            ("payee", F::Payee),
            ("amount", F::Amount),
            ("only if the balance is above (ETH)", F::Amount),
            ("from wallet", F::Wallet),
        ],
        action: Action::Build(|v| {
            Reply::Plan(vec![Item::If(Box::new(Cond {
                read: Read::Balance(v[3].clone()),
                op: ">".into(),
                value: v[2].clone(),
                then: vec![Item::Request(pay(&v[3], &[&v[0]], &[&v[1]], ""))],
                otherwise: vec![],
            }))])
        }),
    },
    // Recurring.
    Preset {
        group: "Recurring",
        title: "Recurring payment (the payee collects)",
        fields: RECURRING,
        action: Action::Build(|v| recurring(v, false)),
    },
    Preset {
        group: "Recurring",
        title: "Recurring payment paid from a deposit",
        fields: &[
            ("payee", F::Payee),
            ("amount each time", F::Amount),
            ("every", F::Every),
            ("how many times", F::Count),
            ("first payment (YYYY-MM-DD, empty for today)", F::Date),
            ("from wallet", F::Wallet),
            ("payments to deposit now (empty for all)", F::OptCount),
        ],
        action: Action::Build(|v| recurring(v, true)),
    },
    Preset {
        group: "Recurring",
        title: "Show recurring payments",
        fields: &[],
        action: Action::Build(|_| Reply::Query(Query::Mandates)),
    },
    Preset {
        group: "Recurring",
        title: "Pause a recurring payment",
        fields: MANDATE,
        action: Action::Build(|v| {
            Reply::Admin(Admin::MandatePause {
                payer: v[1].clone(),
                id: id(&v[0]),
            })
        }),
    },
    Preset {
        group: "Recurring",
        title: "Resume a recurring payment",
        fields: &[
            ("mandate number", F::Id),
            ("wallet", F::Wallet),
            ("pay the missed ones", F::YesNo),
        ],
        action: Action::Build(|v| {
            Reply::Admin(Admin::MandateResume {
                payer: v[1].clone(),
                id: id(&v[0]),
                pay_missed: v[2] == "yes",
            })
        }),
    },
    Preset {
        group: "Recurring",
        title: "Cancel a recurring payment",
        fields: MANDATE,
        action: Action::Build(|v| {
            Reply::Admin(Admin::MandateCancel {
                payer: v[1].clone(),
                id: id(&v[0]),
            })
        }),
    },
    Preset {
        group: "Recurring",
        title: "Revoke all recurring payments of a wallet",
        fields: &[("wallet", F::Wallet)],
        action: Action::Build(|v| {
            Reply::Admin(Admin::MandateRevoke {
                payer: v[0].clone(),
            })
        }),
    },
    Preset {
        group: "Recurring",
        title: "Add to the deposit or gas",
        fields: &[
            ("deposit (ETH, empty for none)", F::OptAmount),
            ("gas (ETH, empty for none)", F::OptAmount),
            ("wallet", F::Wallet),
        ],
        action: Action::Build(|v| {
            if v[0].is_empty() && v[1].is_empty() {
                return Reply::Chat("Give a deposit or a gas amount.".into());
            }
            Reply::Admin(Admin::RecurringFund {
                payer: v[2].clone(),
                deposit: v[0].clone(),
                gas: v[1].clone(),
            })
        }),
    },
    Preset {
        group: "Recurring",
        title: "Withdraw from the deposit",
        fields: &[
            ("amount (ETH, empty for all)", F::OptAmount),
            ("also return the gas money", F::YesNo),
            ("wallet", F::Wallet),
        ],
        action: Action::Build(|v| {
            Reply::Admin(Admin::RecurringWithdraw {
                payer: v[2].clone(),
                amount: Some(v[0].clone()).filter(|a| !a.is_empty()),
                sweep_gas: v[1] == "yes",
            })
        }),
    },
    // Payees and tags.
    Preset {
        group: "Payees and tags",
        title: "Add a payee",
        fields: &[
            ("name", F::Name),
            ("address (0x...)", F::Address),
            ("weekly cap (ETH, empty for none)", F::OptAmount),
            ("per-payment cap (ETH, empty for none)", F::OptAmount),
        ],
        action: Action::Build(|v| {
            // An ENS name is looked up and its address fixed when saved (D106).
            let key = if v[1].ends_with(".eth") {
                "ens"
            } else {
                "address"
            };
            let mut c = json!({"change": "payee_add", "name": v[0], key: v[1]});
            if !v[2].is_empty() {
                c["weekly_cap"] = json!(v[2]);
            }
            if !v[3].is_empty() {
                c["tx_cap"] = json!(v[3]);
            }
            config(c)
        }),
    },
    Preset {
        group: "Payees and tags",
        title: "Set a payee's weekly cap",
        fields: &[
            ("payee", F::SavedPayee),
            ("weekly cap (ETH, empty to remove it)", F::Cap),
        ],
        action: Action::Build(|v| {
            config(json!({"change": "payee_set_cap", "name": v[0], "weekly_cap": v[1]}))
        }),
    },
    Preset {
        group: "Payees and tags",
        title: "Set a payee's per-payment cap",
        fields: &[
            ("payee", F::SavedPayee),
            ("per-payment cap (ETH, empty to remove it)", F::Cap),
        ],
        action: Action::Build(|v| {
            config(json!({"change": "payee_set_cap", "name": v[0], "tx_cap": v[1]}))
        }),
    },
    Preset {
        group: "Payees and tags",
        title: "Remove a payee",
        fields: &[("payee", F::SavedPayee)],
        action: Action::Build(|v| config(json!({"change": "payee_remove", "name": v[0]}))),
    },
    Preset {
        group: "Payees and tags",
        title: "Add a tag",
        fields: &[("tag name", F::Name)],
        action: Action::Build(|v| config(json!({"change": "tag_add", "name": v[0]}))),
    },
    Preset {
        group: "Payees and tags",
        title: "Link a payee to a tag",
        fields: &[("payee", F::SavedPayee), ("tag", F::SavedTag)],
        action: Action::Build(|v| {
            config(json!({"change": "tag_link", "payee": v[0], "tag": v[1]}))
        }),
    },
    Preset {
        group: "Payees and tags",
        title: "Unlink a payee from its tag",
        fields: &[("payee", F::SavedPayee)],
        action: Action::Build(|v| config(json!({"change": "tag_unlink", "payee": v[0]}))),
    },
    Preset {
        group: "Payees and tags",
        title: "Hide a tag from new payments",
        fields: &[("tag", F::SavedTag)],
        action: Action::Build(|v| Reply::Admin(Admin::TagRemove { name: v[0].clone() })),
    },
    // Reads.
    Preset {
        group: "Look up",
        title: "Status: balances, caps and more",
        fields: &[("show", F::Section)],
        action: Action::Build(|v| {
            Reply::Submit(if v[0].is_empty() {
                json!({"intent": "status"})
            } else {
                json!({"intent": "status", "sections": [v[0]]})
            })
        }),
    },
    Preset {
        group: "Look up",
        title: "How much did I spend",
        fields: PERIOD,
        action: Action::Build(|v| {
            let window = match v[0].as_str() {
                "today" => "'start of day'",
                "30d" => "'-30 days'",
                "all" => "'-100 years'",
                _ => "'-7 days'",
            };
            let (payee, tag) = (v[1].as_str(), v[2].as_str());
            Reply::Query(Query::Sql {
                sql: pipeline::spent_sql(
                    window,
                    Some(payee).filter(|s| !s.is_empty()),
                    Some(tag).filter(|s| !s.is_empty()),
                ),
            })
        }),
    },
    Preset {
        group: "Look up",
        title: "Payment history",
        fields: PERIOD,
        action: Action::Build(log),
    },
    Preset {
        group: "Look up",
        title: "Caps and what is left of them",
        fields: &[],
        action: Action::Build(|_| Reply::Query(Query::Caps)),
    },
    Preset {
        group: "Look up",
        title: "Saved payees and wallets",
        fields: &[],
        action: Action::Build(|_| Reply::Query(Query::Directory)),
    },
    Preset {
        group: "Look up",
        title: "Tags",
        fields: &[],
        action: Action::Build(|_| Reply::Query(Query::Tags)),
    },
    Preset {
        group: "Look up",
        title: "Payments still pending",
        fields: &[],
        action: Action::Build(|_| Reply::Query(Query::Pending)),
    },
    Preset {
        group: "Look up",
        title: "One payment by its transaction hash",
        fields: &[("transaction hash (0x...)", F::Hash)],
        action: Action::Build(|v| Reply::Query(Query::Tx { hash: v[0].clone() })),
    },
    // Stuck payments.
    Preset {
        group: "Stuck payments",
        title: "Speed up a stuck payment",
        fields: &[("transaction hash (0x...)", F::Hash)],
        action: Action::Build(|v| Reply::Admin(Admin::SpeedUp { hash: v[0].clone() })),
    },
    Preset {
        group: "Stuck payments",
        title: "Cancel a stuck payment",
        fields: &[("transaction hash (0x...)", F::Hash)],
        action: Action::Build(|v| Reply::Admin(Admin::Cancel { hash: v[0].clone() })),
    },
    Preset {
        group: "Stuck payments",
        title: "Check pending payments now",
        fields: &[],
        action: Action::Build(|_| Reply::Admin(Admin::ClearPending)),
    },
    Preset {
        group: "Stuck payments",
        title: "Turn the stuck-payment watchdog on or off",
        fields: &[("watchdog", F::OnOff)],
        action: Action::Build(|v| Reply::Admin(Admin::Watchdog { on: v[0] == "on" })),
    },
    // Settings.
    Preset {
        group: "Settings",
        title: "Switch network",
        fields: &[("network", F::Network)],
        action: Action::Build(|v| {
            Reply::Admin(Admin::NetworkUse {
                network: v[0].clone(),
            })
        }),
    },
    Preset {
        group: "Settings",
        title: "List networks and RPC providers",
        fields: &[],
        action: Action::Build(|_| Reply::Networks),
    },
    Preset {
        group: "Settings",
        title: "Use another RPC provider",
        fields: &[("provider", F::Rpc)],
        action: Action::Build(|v| {
            Reply::Admin(Admin::RpcUse {
                network: None,
                name: v[0].clone(),
            })
        }),
    },
    Preset {
        group: "Settings",
        title: "Add an RPC provider",
        fields: &[
            ("network", F::Network),
            ("provider name", F::Name),
            ("URL (https://...)", F::Url),
        ],
        action: Action::Build(|v| {
            Reply::Admin(Admin::RpcAdd {
                network: v[0].clone(),
                name: v[1].clone(),
                url: v[2].clone(),
            })
        }),
    },
    Preset {
        group: "Settings",
        title: "Remove an RPC provider",
        fields: &[("provider", F::Rpc)],
        action: Action::Build(|v| {
            Reply::Admin(Admin::RpcRemove {
                network: None,
                name: v[0].clone(),
            })
        }),
    },
    Preset {
        group: "Settings",
        title: "Batching mode for several payees",
        fields: &[("mode", F::Mode)],
        action: Action::Build(|v| Reply::Admin(Admin::BatchMode { mode: v[0].clone() })),
    },
    Preset {
        group: "Settings",
        title: "Allow reads (history, balances, saved names)",
        fields: &[],
        action: Action::Build(|_| Reply::Admin(Admin::PipelineAllow)),
    },
    Preset {
        group: "Settings",
        title: "Deny reads",
        fields: &[],
        action: Action::Build(|_| Reply::Admin(Admin::PipelineDeny)),
    },
    Preset {
        group: "Settings",
        title: "Set or change the policy password",
        fields: &[],
        action: Action::Build(|_| Reply::Admin(Admin::PasswordSet)),
    },
    Preset {
        group: "Settings",
        title: "Add a wallet from a keystore file",
        fields: &[("wallet name", F::Name), ("keystore file path", F::Path)],
        action: Action::Build(|v| Reply::AddWallet {
            name: v[0].clone(),
            path: v[1].clone(),
        }),
    },
    Preset {
        group: "Settings",
        title: "Rotate the recurring-payment executor key",
        fields: &[("wallet", F::Wallet)],
        action: Action::Build(|v| {
            Reply::Admin(Admin::RecurringRotate {
                payer: v[0].clone(),
            })
        }),
    },
    Preset {
        group: "Settings",
        title: "Calibrate gas estimates",
        fields: &[],
        action: Action::Build(|_| Reply::Admin(Admin::Calibrate)),
    },
    Preset {
        group: "Wallet",
        title: "Try zkapi-clientd again",
        fields: &[],
        action: Action::Retry,
    },
    Preset {
        group: "Wallet",
        title: "Quit",
        fields: &[],
        action: Action::Quit,
    },
];

/// One picker option.
struct Opt {
    label: String,
    value: String,
    enabled: bool,
}

const ADDRESS: &str = "\0address";

fn opt(label: &str, value: &str) -> Opt {
    Opt {
        label: label.into(),
        value: value.into(),
        enabled: true,
    }
}

fn names(list: &[String]) -> Vec<Opt> {
    list.iter().map(|n| opt(n, n)).collect()
}

/// A picker's options, or None for a field typed into a box.
fn options(kind: F, n: &Names, payer: Option<&str>) -> Option<Vec<Opt>> {
    let tag_or_none = |list: &[String], none: &str| {
        let mut o = vec![opt(none, "")];
        o.extend(names(list));
        o
    };
    Some(match kind {
        F::Payee => {
            let mut o = names(&n.payees);
            let label = if n.ens() {
                "type an address or ENS name..."
            } else {
                "paste an address..."
            };
            o.push(opt(label, ADDRESS));
            o
        }
        F::SavedPayee => names(&n.payees),
        F::OptPayee => tag_or_none(&n.payees, "(any payee)"),
        F::Wallet => {
            // The default wallet first.
            let mut w = n.wallets.clone();
            if let Some(i) = payer.and_then(|p| w.iter().position(|x| x == p)) {
                let p = w.remove(i);
                w.insert(0, p);
            }
            names(&w)
        }
        F::Tag => tag_or_none(&n.tags, "(none)"),
        F::SavedTag => names(&n.tags),
        F::Every => ["day", "week", "month"].iter().map(|e| opt(e, e)).collect(),
        F::Currency => vec![
            opt("ETH", "ETH"),
            Opt {
                label: "USDC (not supported yet)".into(),
                value: "USDC".into(),
                enabled: false,
            },
            Opt {
                label: "DAI (not supported yet)".into(),
                value: "DAI".into(),
                enabled: false,
            },
        ],
        F::Network => {
            let list: Vec<String> = if n.networks.is_empty() {
                PINNED.iter().map(|s| s.to_string()).collect()
            } else {
                n.networks.clone()
            };
            names(&list)
        }
        F::Rpc => names(&n.rpcs),
        F::Period => vec![
            opt("last 7 days", "7d"),
            opt("today", "today"),
            opt("last 30 days", "30d"),
            opt("all time", "all"),
        ],
        F::Section => {
            let mut o = vec![opt("everything", "")];
            o.extend(
                [
                    "wallets", "caps", "mandates", "deposits", "pending", "settings", "tags",
                    "payees",
                ]
                .iter()
                .map(|s| opt(s, s)),
            );
            o
        }
        F::Mode => ["A", "B", "B.1", "B.2"].iter().map(|m| opt(m, m)).collect(),
        F::OnOff => vec![opt("on", "on"), opt("off", "off")],
        F::YesNo => vec![opt("no", "no"), opt("yes", "yes")],
        _ => return None,
    })
}

/// Whether a typed character can be part of the field at all.
fn accepts(kind: F, c: char) -> bool {
    match kind {
        F::Amount | F::OptAmount | F::Cap => c.is_ascii_digit() || c == '.',
        F::Count | F::OptCount | F::Id => c.is_ascii_digit(),
        F::Date => c.is_ascii_digit() || c == '-',
        F::Name => c.is_ascii_alphanumeric() || c == '_' || c == '-',
        // An ENS name's letters are taken everywhere, so off Sepolia it is told why it can't be used.
        F::Address | F::Recipient => c.is_ascii_alphanumeric() || c == '-' || c == '.',
        F::Hash => c.is_ascii_hexdigit() || c == 'x' || c == 'X',
        F::Path | F::Url => !c.is_control() && !c.is_whitespace(),
        _ => false,
    }
}

fn is_eth(s: &str) -> bool {
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    !(int.is_empty() && frac.is_empty())
        && !frac.contains('.')
        && frac.len() <= 18
        && int.len() <= 12
        && s.chars().any(|c| c != '0' && c != '.')
}

fn hex(s: &str, len: usize) -> bool {
    s.len() == len + 2 && s.starts_with("0x") && s[2..].chars().all(|c| c.is_ascii_hexdigit())
}

fn date(s: &str) -> bool {
    let p: Vec<&str> = s.split('-').collect();
    let num = |t: &str, n: usize| t.len() == n && t.chars().all(|c| c.is_ascii_digit());
    match p.as_slice() {
        [y, m, d] if num(y, 4) && num(m, 2) && num(d, 2) => {
            let (m, d): (u32, u32) = (m.parse().unwrap_or(0), d.parse().unwrap_or(0));
            (1..=12).contains(&m) && (1..=31).contains(&d)
        }
        _ => false,
    }
}

/// The value a typed field holds, or why it can't be used.
fn finish(kind: F, text: &str) -> Result<String, String> {
    let t = text.trim();
    let ok = |b: bool, why: &str| {
        if b {
            Ok(t.to_string())
        } else {
            Err(why.to_string())
        }
    };
    match kind {
        F::Amount => ok(is_eth(t), "an amount in ETH above 0, like 0.01"),
        F::OptAmount if t.is_empty() => Ok(String::new()),
        F::OptAmount => ok(is_eth(t), "an amount in ETH above 0, or leave it empty"),
        F::Cap if t.is_empty() => Ok("none".into()),
        F::Cap => ok(is_eth(t), "an amount in ETH above 0, or leave it empty"),
        F::Count => ok(
            t.parse::<u32>().is_ok_and(|n| (1..=10_000).contains(&n)),
            "a whole number from 1 to 10000",
        ),
        F::OptCount if t.is_empty() => Ok(String::new()),
        F::OptCount => ok(
            t.parse::<u32>().is_ok_and(|n| (1..=10_000).contains(&n)),
            "a whole number from 1 to 10000, or leave it empty",
        ),
        F::Id => ok(t.parse::<u64>().is_ok(), "the number shown in the list"),
        F::Date if t.is_empty() => Ok(String::new()),
        F::Date => ok(date(t), "a date like 2026-12-01, or leave it empty"),
        F::Name if !t.is_empty() && t.len() <= 32 => Ok(t.to_lowercase()),
        F::Name => Err("1 to 32 letters, digits, _ or -".into()),
        F::Address | F::Recipient if hex(&t.to_lowercase(), 40) => Ok(t.to_string()),
        F::Recipient => ens_name(t).ok_or("0x and 40 hex digits, or a .eth name".into()),
        F::Address if ens_name(t).is_some() => {
            Err("ENS names work on Sepolia only: switch network, or use the 0x address".into())
        }
        F::Address => Err("0x and 40 hex digits".into()),
        F::Hash => ok(hex(&t.to_lowercase(), 64), "0x and 64 hex digits"),
        F::Path => ok(!t.is_empty() && t.len() <= 512, "a file path"),
        F::Url => ok(
            (t.starts_with("https://") || t.starts_with("http://")) && t.len() <= 512,
            "a URL starting with https://",
        ),
        _ => Err("pick one of the options".into()),
    }
}

/// How a line of the preset screen looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Look {
    Header,
    Item,
    Selected,
    Disabled,
    Done,
    Error,
}

/// What the screen shows: the list or form lines, and the box being typed into.
pub struct View {
    pub title: String,
    pub lines: Vec<(String, Look)>,
    /// The selected line, to keep it on screen.
    pub selected: usize,
    /// `(label, text)` while a box is being typed into.
    pub typing: Option<(String, String)>,
}

/// What the user chose.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Run this; `summary` is the line shown as what the user asked.
    Run {
        summary: String,
        reply: Reply,
    },
    Retry,
    Quit,
}

struct Form {
    preset: usize,
    values: Vec<String>,
    sel: usize,
    text: String,
    /// A pasted address in place of a saved payee.
    address: bool,
    error: Option<String>,
}

pub struct Presets {
    pub names: Names,
    pub payer: Option<String>,
    /// Whether "Try zkapi-clientd again" is offered (a zkapi backend is set).
    pub retry: bool,
    menu: usize,
    form: Option<Form>,
}

impl Presets {
    pub fn new(names: Names, payer: Option<String>, retry: bool) -> Presets {
        Presets {
            names,
            payer,
            retry,
            menu: 0,
            form: None,
        }
    }

    /// The presets on the menu, in order.
    fn shown(&self) -> Vec<usize> {
        (0..PRESETS.len())
            .filter(|&i| self.retry || !matches!(PRESETS[i].action, Action::Retry))
            .collect()
    }

    fn field(&self, f: &Form) -> Option<(&'static str, F)> {
        PRESETS[f.preset].fields.get(f.values.len()).copied()
    }

    /// The field's kind while typing: a pasted address is typed in a payee's place.
    fn typed_kind(&self, f: &Form, kind: F) -> F {
        match (if f.address { F::Address } else { kind }, self.names.ens()) {
            (F::Address, true) => F::Recipient,
            (k, _) => k,
        }
    }

    fn opts(&self, kind: F) -> Option<Vec<Opt>> {
        options(kind, &self.names, self.payer.as_deref())
    }

    pub fn view(&self) -> View {
        let Some(f) = &self.form else {
            let mut lines = Vec::new();
            let mut selected = 0;
            let mut group = "";
            for (n, &i) in self.shown().iter().enumerate() {
                let p = &PRESETS[i];
                if p.group != group {
                    group = p.group;
                    lines.push((group.to_string(), Look::Header));
                }
                if n == self.menu {
                    selected = lines.len();
                }
                let look = if n == self.menu {
                    Look::Selected
                } else {
                    Look::Item
                };
                lines.push((format!("  {}", p.title), look));
            }
            return View {
                title: " zkapi isn't connected: pick a preset command (↑/↓, Enter) ".into(),
                lines,
                selected,
                typing: None,
            };
        };
        let p = &PRESETS[f.preset];
        let mut lines: Vec<(String, Look)> = (p.fields.iter().zip(&f.values))
            .map(|((label, _), v)| {
                let v = if v.is_empty() { "-" } else { v };
                (format!("{label}: {v}"), Look::Done)
            })
            .collect();
        let mut selected = lines.len();
        let mut typing = None;
        if let Some((label, kind)) = self.field(f) {
            match self.opts(kind).filter(|_| !f.address) {
                Some(opts) => {
                    lines.push((format!("{label}:"), Look::Header));
                    selected = lines.len() + f.sel;
                    if opts.is_empty() {
                        lines.push((empty_hint(kind).into(), Look::Error));
                    }
                    for (i, o) in opts.iter().enumerate() {
                        let look = match (o.enabled, i == f.sel) {
                            (false, _) => Look::Disabled,
                            (true, true) => Look::Selected,
                            (true, false) => Look::Item,
                        };
                        lines.push((format!("  {}", o.label), look));
                    }
                }
                None => {
                    let label = match (self.typed_kind(f, kind), f.address) {
                        (F::Recipient, _) => "address (0x...) or ENS name (.eth)",
                        (_, true) => "address (0x...)",
                        _ => label,
                    };
                    lines.push((format!("{label}: {}_", f.text), Look::Selected));
                    typing = Some((label.to_string(), f.text.clone()));
                }
            }
        }
        if let Some(e) = &f.error {
            lines.push((e.clone(), Look::Error));
        }
        View {
            title: format!(" {} (Esc goes back) ", p.title),
            lines,
            selected,
            typing,
        }
    }

    pub fn key(&mut self, k: Key) -> Option<Outcome> {
        let Some(f) = self.form.as_mut() else {
            let n = self.shown().len();
            match k {
                Key::Up => self.menu = (self.menu + n - 1) % n,
                Key::Down => self.menu = (self.menu + 1) % n,
                Key::Enter => {
                    let i = self.shown()[self.menu];
                    self.form = Some(Form {
                        preset: i,
                        values: vec![],
                        sel: 0,
                        text: String::new(),
                        address: false,
                        error: None,
                    });
                    return self.advance();
                }
                Key::Esc => return Some(Outcome::Quit),
                _ => {}
            }
            return None;
        };
        f.error = None;
        let (_, kind) = PRESETS[f.preset].fields[f.values.len()];
        let picker = if f.address {
            None
        } else {
            options(kind, &self.names, self.payer.as_deref())
        };
        let typed = self.typed_kind(self.form.as_ref()?, kind);
        let f = self.form.as_mut()?;
        match (picker, k) {
            (_, Key::Esc) => {
                if f.address {
                    f.address = false;
                    f.text.clear();
                } else if f.values.pop().is_none() {
                    self.form = None;
                } else {
                    f.sel = 0;
                    f.text.clear();
                }
            }
            (Some(opts), Key::Up | Key::Down) if !opts.is_empty() => {
                let n = opts.len();
                let step = if k == Key::Up { n - 1 } else { 1 };
                let mut s = f.sel;
                for _ in 0..n {
                    s = (s + step) % n;
                    if opts[s].enabled {
                        break;
                    }
                }
                f.sel = s;
            }
            (Some(opts), Key::Enter) => match opts.get(f.sel) {
                Some(o) if o.value == ADDRESS => f.address = true,
                Some(o) if o.enabled => {
                    f.values.push(o.value.clone());
                    f.sel = 0;
                    return self.advance();
                }
                _ => {}
            },
            (None, Key::Char(c)) if accepts(typed, c) && f.text.len() < 512 => f.text.push(c),
            (None, Key::Back) => {
                f.text.pop();
            }
            (None, Key::Enter) => match finish(typed, &f.text) {
                Ok(v) => {
                    f.values.push(v);
                    f.text.clear();
                    // The next picker starts at its first option.
                    f.sel = 0;
                    f.address = false;
                    return self.advance();
                }
                Err(why) => f.error = Some(why),
            },
            _ => {}
        }
        None
    }

    /// After a field is filled: the next one, or the finished command.
    fn advance(&mut self) -> Option<Outcome> {
        let f = self.form.as_ref()?;
        let p = &PRESETS[f.preset];
        if f.values.len() < p.fields.len() {
            return None;
        }
        let f = self.form.take()?;
        Some(match &p.action {
            Action::Quit => Outcome::Quit,
            Action::Retry => Outcome::Retry,
            Action::Build(build) => {
                let filled: Vec<String> = (p.fields.iter().zip(&f.values))
                    .filter(|(_, v)| !v.is_empty())
                    .map(|((label, _), v)| format!("{label} {v}"))
                    .collect();
                let summary = if filled.is_empty() {
                    p.title.to_string()
                } else {
                    format!("{}: {}", p.title, filled.join(", "))
                };
                Outcome::Run {
                    summary,
                    reply: build(&f.values),
                }
            }
        })
    }
}

fn empty_hint(kind: F) -> &'static str {
    match kind {
        F::SavedPayee | F::Payee => "  (no saved payees: add one, or allow reads to list them)",
        F::Wallet => "  (no wallets: add one from a keystore file, or allow reads)",
        F::SavedTag => "  (no tags: add one first)",
        F::Rpc => "  (no providers listed: allow reads)",
        _ => "  (nothing to pick)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Names {
        Names::from_context(&json!({"wallets": ["main", "savings"],
            "payees": [{"name": "vinay", "tag": "rent"}, {"name": "rahul", "tag": null}],
            "tags": ["rent", "food"], "network": "sepolia",
            "networks": [{"name": "sepolia", "rpcs": ["publicnode", "mine"]}, {"name": "hoodi", "rpcs": ["publicnode"]}]}))
    }

    fn presets() -> Presets {
        Presets::new(names(), Some("savings".into()), true)
    }

    fn press(p: &mut Presets, keys: &[Key]) -> Option<Outcome> {
        let mut last = None;
        for k in keys {
            last = p.key(*k);
        }
        last
    }

    fn typed(s: &str) -> Vec<Key> {
        let mut k: Vec<Key> = s.chars().map(Key::Char).collect();
        k.push(Key::Enter);
        k
    }

    fn open(p: &mut Presets, title: &str) {
        let n = p
            .shown()
            .iter()
            .position(|&i| PRESETS[i].title == title)
            .unwrap();
        p.menu = n;
        assert_eq!(p.key(Key::Enter), None, "{title} has fields");
    }

    fn engine_accepts(v: &Value) {
        let mut v = v.clone();
        v["requested_at"] = json!(1);
        policy_engine::input::parse(&v.to_string()).unwrap_or_else(|e| panic!("{v}: {e:#}"));
    }

    #[test]
    fn names_come_from_query_context() {
        let n = names();
        assert_eq!(n.wallets, ["main", "savings"]);
        assert_eq!(n.payees, ["vinay", "rahul"]);
        assert_eq!(n.rpcs, ["publicnode", "mine"]);
        assert_eq!(Names::from_context(&Value::Null), Names::default());
    }

    #[test]
    fn pay_someone_from_pickers_and_a_checked_amount() {
        let mut p = presets();
        open(&mut p, "Pay someone");
        // vinay is first; letters can't go into the amount, only digits and a dot.
        let mut keys = vec![Key::Enter];
        keys.extend(typed("0.0x1"));
        let out = press(&mut p, &keys);
        assert_eq!(out, None);
        assert!(p.view().lines.iter().any(|(l, _)| l == "amount: 0.01"));
        // Currency: ETH, and USDC can't be chosen.
        assert_eq!(p.key(Key::Down), None);
        assert_eq!(p.form.as_ref().unwrap().sel, 0, "USDC and DAI are skipped");
        // Tag rent, then the default wallet (savings) first.
        let out = press(&mut p, &[Key::Enter, Key::Down, Key::Enter, Key::Enter]);
        let Some(Outcome::Run {
            reply: Reply::Submit(v),
            summary,
        }) = out
        else {
            panic!("{out:?}")
        };
        assert_eq!(
            v,
            json!({"intent": "pay", "payer": "savings", "payees": ["vinay"], "amounts": ["0.01"], "tags": ["rent"]})
        );
        assert!(
            summary.starts_with("Pay someone: payee vinay, amount 0.01"),
            "{summary}"
        );
        engine_accepts(&v);
        assert!(p.form.is_none(), "back on the menu");
    }

    #[test]
    fn a_pasted_address_is_checked() {
        let mut p = presets();
        open(&mut p, "Pay someone");
        press(&mut p, &[Key::Up, Key::Enter]); // "paste an address..."
        press(&mut p, &typed("0x12"));
        assert!(p.view().lines.iter().any(|(_, l)| *l == Look::Error));
        let addr = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
        for _ in 0..4 {
            p.key(Key::Back);
        }
        press(&mut p, &typed(addr));
        assert_eq!(p.form.as_ref().unwrap().values, [addr]);
    }

    #[test]
    fn esc_steps_back_then_leaves() {
        let mut p = presets();
        open(&mut p, "Pay someone");
        p.key(Key::Enter);
        assert_eq!(p.form.as_ref().unwrap().values.len(), 1);
        p.key(Key::Esc);
        assert_eq!(p.form.as_ref().unwrap().values.len(), 0);
        p.key(Key::Esc);
        assert!(p.form.is_none());
        assert_eq!(p.key(Key::Esc), Some(Outcome::Quit));
    }

    #[test]
    fn typed_fields_take_only_what_they_can_hold() {
        assert!(is_eth("0.01") && is_eth("1") && is_eth(".5") && is_eth("2."));
        for bad in ["", ".", "0", "0.000", "1.2.3", "1234567890123"] {
            assert!(!is_eth(bad), "{bad}");
        }
        assert!(!accepts(F::Amount, 'e') && !accepts(F::Amount, ' '));
        assert!(date("2026-12-01") && !date("2026-13-01") && !date("26-12-01"));
        assert_eq!(finish(F::Cap, ""), Ok("none".into()));
        assert_eq!(finish(F::Date, ""), Ok(String::new()));
        assert_eq!(finish(F::Name, "Rent"), Ok("rent".into()));
        assert!(finish(F::Count, "0").is_err() && finish(F::Count, "4").is_ok());
        assert!(finish(F::Hash, &format!("0x{}", "a".repeat(64))).is_ok());
        assert!(finish(F::Url, "ftp://x").is_err());
    }

    #[test]
    fn ens_names_follow_the_engine_and_only_on_sepolia() {
        let long = format!("{}.eth", "a".repeat(64));
        for n in [
            "alice.eth",
            "Pay.Alice.eth",
            "a-b.eth",
            "x1.eth",
            "alice.xyz",
            "-a.eth",
            "a-.eth",
            ".eth",
            "alice..eth",
            "ålice.eth",
            "alice",
            &long,
        ] {
            assert_eq!(ens_name(n), policy_engine::ens::name(n).ok(), "{n}");
        }
        // Pay someone on Sepolia, by ENS name.
        let mut p = presets();
        open(&mut p, "Pay someone");
        press(&mut p, &[Key::Up, Key::Enter]);
        assert!(
            p.view()
                .lines
                .iter()
                .any(|(l, _)| l.contains("ENS name (.eth)"))
        );
        press(&mut p, &typed("Alice.eth"));
        press(&mut p, &typed("0.01"));
        let out = press(&mut p, &[Key::Enter, Key::Enter, Key::Enter]);
        let Some(Outcome::Run {
            reply: Reply::Submit(v),
            ..
        }) = out
        else {
            panic!("{out:?}")
        };
        assert_eq!(v["payees"], json!(["alice.eth"]));
        engine_accepts(&v);
        // Add a payee by ENS name: the name is still asked for.
        open(&mut p, "Add a payee");
        press(&mut p, &typed("alice"));
        press(&mut p, &typed("alice.eth"));
        let out = press(&mut p, &[Key::Enter, Key::Enter]);
        let Some(Outcome::Run {
            reply: Reply::Submit(v),
            ..
        }) = out
        else {
            panic!("{out:?}")
        };
        assert_eq!(
            v["changes"][0],
            json!({"change": "payee_add", "name": "alice", "ens": "alice.eth"})
        );
        engine_accepts(&v);
        // Elsewhere an ENS name is refused with the reason, and the option says address only.
        let hoodi = Names {
            network: "hoodi".into(),
            ..names()
        };
        let mut q = Presets::new(hoodi, Some("savings".into()), true);
        open(&mut q, "Pay someone");
        assert!(
            q.view()
                .lines
                .iter()
                .any(|(l, _)| l.contains("paste an address..."))
        );
        press(&mut q, &[Key::Up, Key::Enter]);
        press(&mut q, &typed("alice.eth"));
        assert!(
            q.view()
                .lines
                .iter()
                .any(|(l, _)| l.contains("Sepolia only"))
        );
        assert!(q.form.as_ref().unwrap().values.is_empty());
    }

    /// Fills every preset with its first option or a valid typed value, and checks each one
    /// builds something the engine (for requests) or the wallet can use.
    #[test]
    fn every_preset_builds_a_usable_reply() {
        let sample = |kind: F| match kind {
            F::Amount | F::OptAmount | F::Cap => "0.01".to_string(),
            F::Count | F::OptCount | F::Id => "3".into(),
            F::Date => "2026-12-01".into(),
            F::Name => "newname".into(),
            F::Address => "0x70997970c51812dc3a010c7d01b50e0d17dc79c8".into(),
            F::Hash => format!("0x{}", "ab".repeat(32)),
            F::Path => "/tmp/keystore".into(),
            F::Url => "https://rpc.example".into(),
            _ => unreachable!(),
        };
        let mut p = presets();
        for (n, &i) in p.shown().iter().enumerate() {
            let mut q = presets();
            q.menu = n;
            let mut out = q.key(Key::Enter);
            for &(label, kind) in PRESETS[i].fields {
                out = match options(kind, &q.names, q.payer.as_deref()) {
                    // A second payee differs from the first.
                    Some(_) if label.starts_with("second") => {
                        press(&mut q, &[Key::Down, Key::Enter])
                    }
                    Some(_) => q.key(Key::Enter),
                    None => press(&mut q, &typed(&sample(kind))),
                };
            }
            let title = PRESETS[i].title;
            match out {
                Some(Outcome::Run { reply, .. }) => match reply {
                    Reply::Submit(v) => engine_accepts(&v),
                    Reply::Plan(items) => {
                        let [Item::If(c)] = items.as_slice() else {
                            panic!("{title}")
                        };
                        let [Item::Request(v)] = c.then.as_slice() else {
                            panic!("{title}")
                        };
                        engine_accepts(v);
                    }
                    Reply::Chat(why) => panic!("{title}: {why}"),
                    _ => {}
                },
                Some(Outcome::Retry | Outcome::Quit) => {}
                None => panic!("{title} didn't finish"),
            }
        }
        // Without a zkapi backend there is nothing to retry.
        p.retry = false;
        assert!(
            p.shown()
                .iter()
                .all(|&i| !matches!(PRESETS[i].action, Action::Retry))
        );
        assert!(p.shown().len() >= 40, "{}", p.shown().len());
    }
}
