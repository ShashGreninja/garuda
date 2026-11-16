//! A live evaluation of the pipeline's model on the questions users ask about their money:
//!
//! ```sh
//! WALLET_LLM=ollama cargo test -p wallet --release eval -- --ignored --nocapture
//! EVAL_ONLY=spend cargo test ...   # only the cases whose question contains "spend"
//! ```
//!
//! It builds a history database the way the daemon does (engine payments through
//! `storage::Writer`, the chain's transfers through `activity::sync` from a fake indexer that
//! answers like the real one, EIP-7708 duplicates included), asks the model each question with
//! the wallet's own system prompt, runs its answer through the engine's parser and read paths
//! (with the wallet's one retry after a refusal) and checks the result against a reference
//! computed from the same database. For an `insight`, the one-sentence answer the wallet shows
//! is checked too. Nothing is signed or sent: actions are checked by intent only.

use std::cell::RefCell;
use std::path::PathBuf;

use alloy_primitives::{Address, U256};
use engine_proto::Query;
use policy_engine::daemon::activity;
use policy_engine::daemon::indexer::Source;
use policy_engine::types::{Network, ReadRequest, Request};
use policy_engine::{query, storage, store};
use serde_json::{Value, json};

use crate::llm::{self, Llm};
use crate::pipeline::Reply;

const CHAIN: u64 = 39_438_165;
const SAVINGS: &str = "0x1111111111111111111111111111111111111111";
const RAHUL: &str = "0x2222222222222222222222222222222222222222";
const ANSHIKA: &str = "0x4444444444444444444444444444444444444444";
const PARTH: &str = "0x5555555555555555555555555555555555555555";
const KABIR: &str = "0x6666666666666666666666666666666666666666";
/// An address the user trades with from another app; not saved.
const OTHER: &str = "0xa42ddecd827be2f65509b2c02b779996cbf392b7";
/// EIP-7708's system address: the indexer lists each ETH transfer's log from it as a token.
const NATIVE_LOG: &str = "0xfffffffffffffffffffffffffffffffffffffffe";

const H: u64 = 3600;
const D: u64 = 86_400;

fn hash(n: u8) -> String {
    format!("0x{}", format!("{n:02x}").repeat(32))
}

fn eth(s: &str) -> U256 {
    policy_engine::input::eth(s).unwrap()
}

/// One transfer of the fixture: (hash number, from, to, ETH, seconds ago, block, engine tag).
/// A tag means the engine sent it (it is in `transactions` too).
type Row = (
    u8,
    &'static str,
    &'static str,
    &'static str,
    u64,
    u64,
    Option<&'static str>,
);

const ROWS: &[Row] = &[
    (1, SAVINGS, RAHUL, "0.5", 10 * D, 100, Some("rent")),
    (2, OTHER, SAVINGS, "35", 5 * D, 200, None),
    (3, SAVINGS, OTHER, "12", 4 * D, 250, None),
    (4, SAVINGS, PARTH, "0.03", 3 * D, 300, Some("food")),
    (5, SAVINGS, ANSHIKA, "0.02", 2 * D, 400, Some("travel")),
    (6, RAHUL, SAVINGS, "0.1", D + 2 * H, 500, None),
    (7, SAVINGS, RAHUL, "0.002", 2 * H, 800, None),
    (8, SAVINGS, RAHUL, "0.0001", H, 900, Some("rent")),
    (9, KABIR, SAVINGS, "0.25", H / 2, 950, None),
];

/// Answers `idx_syncStatus` and `idx_addressActivity` like the Ephemery indexer: a `tx` item
/// per transfer and, for ETH, its EIP-7708 log as a `token` item with the same hash.
struct Fake {
    items: Vec<Value>,
    calls: RefCell<u32>,
}

impl Source for Fake {
    fn call(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        *self.calls.borrow_mut() += 1;
        match method {
            "idx_syncStatus" => Ok(json!({"indexed_block": 1000, "node_head": 1000,
                "blocks_behind": 0, "finalized_block": 990, "chain_id": CHAIN})),
            "idx_addressActivity" => {
                let from = params[1]["from_block"].as_u64().unwrap_or(0);
                let items: Vec<&Value> = (self.items.iter())
                    .filter(|i| i["block_number"].as_u64().unwrap() >= from)
                    .collect();
                Ok(json!({"items": items, "next_cursor": null}))
            }
            m => anyhow::bail!("unexpected {m}"),
        }
    }
}

struct Fixture {
    dir: PathBuf,
    store: PathBuf,
    db: PathBuf,
    ix: Fake,
    data: store::Data,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture() -> Fixture {
    let dir = std::env::temp_dir().join(format!("wallet-eval-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (store_path, db) = (dir.join("store.json"), dir.join("history.db"));
    std::fs::write(
        &store_path,
        json!({
            "payers": [{"name": "savings", "address": SAVINGS, "account": "savings"}],
            "payees": [
                {"name": "rahul", "address": RAHUL, "txCapWei": "500000000000000000", "weeklyCapWei": "1000000000000000000"},
                {"name": "anshika", "address": ANSHIKA},
                {"name": "parth", "address": PARTH},
                {"name": "kabir", "address": KABIR},
            ],
            "pipelineReads": true,
        })
        .to_string(),
    )
    .unwrap();
    let now = store::now();
    let mut w = storage::Writer::open(&db).unwrap();
    for t in ["rent", "food", "travel"] {
        w.add_tag(t).unwrap();
    }
    let names = [
        (RAHUL, "rahul"),
        (ANSHIKA, "anshika"),
        (PARTH, "parth"),
        (KABIR, "kabir"),
    ];
    let mut items = Vec::new();
    for &(n, from, to, amount, ago, block, tag) in ROWS {
        let at = now - ago;
        if let Some(tag) = tag {
            let payee = names.iter().find(|(a, _)| *a == to).map(|(_, n)| *n);
            let tags = [tag.to_string()];
            let wei = eth(amount);
            let id = w
                .reserve(&storage::NewTx {
                    run_id: "run-eval",
                    input_filename: None,
                    input_filetype: None,
                    chain_id: CHAIN,
                    network_name: "ephemery",
                    payer_wallet_name: "savings",
                    payer_address: from.parse().unwrap(),
                    payee_address: to.parse().unwrap(),
                    payee_name: payee,
                    payee_name_source: payee.map(|_| "saved_payee"),
                    counterparty_type: None,
                    memo: None,
                    amount_wei: wei,
                    amount_gwei: i64::try_from(wei / U256::from(1_000_000_000u64)).ok(),
                    occurred_at: at,
                    overridden: false,
                    breaches: &[],
                    tx_cap_wei: None,
                    weekly_cap_wei: None,
                    week_total_before_wei: U256::ZERO,
                    policy_version: "cedar-1",
                    approver: None,
                    tags: &tags,
                })
                .unwrap();
            w.record_hash(&id, &hash(n)).unwrap();
            w.settle(
                &id,
                &policy_engine::types::Receipt {
                    raw: None,
                    tx_hash: hash(n),
                    block,
                    gas_used: 21_000,
                    gas_price_wei: Some(U256::from(1_000_000_000u64)),
                    success: true,
                },
                None,
                None,
            )
            .unwrap();
        }
        let wei = eth(amount).to_string();
        items.push(
            json!({"kind": "tx", "tx_hash": hash(n), "from": from, "to": to,
            "value": wei, "block_number": block, "timestamp": at + 5}),
        );
        items.push(
            json!({"kind": "token", "tx_hash": hash(n), "token": NATIVE_LOG,
            "from": from, "to": to, "value": wei, "block_number": block, "timestamp": at + 5}),
        );
    }
    drop(w);
    let data = store::load(&store_path).unwrap();
    let ix = Fake {
        items,
        calls: RefCell::new(0),
    };
    activity::sync(
        &ix,
        &net(),
        &data,
        &[("savings".into(), SAVINGS.parse::<Address>().unwrap())],
        &db,
        false,
    )
    .unwrap();
    Fixture {
        dir,
        store: store_path,
        db,
        ix,
        data,
    }
}

fn net() -> Network {
    Network {
        name: "ephemery",
        chain_id: CHAIN,
        rpc_url: String::new(),
    }
}

impl Fixture {
    fn sql(&self, sql: &str) -> anyhow::Result<Value> {
        query::answer(
            &Query::Sql { sql: sql.into() },
            &self.store,
            &self.db,
            CHAIN,
        )
    }

    /// The first cell of a reference query.
    fn first(&self, sql: &str) -> Value {
        let v = self
            .sql(sql)
            .unwrap_or_else(|e| panic!("reference {sql}: {e:#}"));
        v["rows"][0][0].clone()
    }

    /// Every cell of a reference query's first column, lowercase.
    fn column(&self, sql: &str) -> Vec<String> {
        let v = self
            .sql(sql)
            .unwrap_or_else(|e| panic!("reference {sql}: {e:#}"));
        (v["rows"].as_array().unwrap().iter())
            .map(|r| r[0].as_str().unwrap_or_default().to_ascii_lowercase())
            .collect()
    }

    /// The engine's answer to a stamped request, as the daemon would give it. Status reads
    /// need the daemon's chain access: they are checked by intent only (`Null`).
    fn run(&self, req: &Value) -> Result<Value, (String, String)> {
        let mut r = req.clone();
        r["requested_at"] = json!(store::now());
        let parsed = policy_engine::input::parse(&r.to_string())
            .map_err(|e| ("bad_request".to_string(), format!("{e:#}")))?;
        let refused = |e: anyhow::Error| ("refused".to_string(), format!("{e:#}"));
        match parsed {
            Request::Read(ReadRequest::History(q)) => {
                query::answer(&q, &self.store, &self.db, CHAIN).map_err(refused)
            }
            Request::Read(ReadRequest::Insight { sql }) => self.sql(&sql).map_err(refused),
            Request::Read(ReadRequest::Activity {
                wallets,
                direction,
                counterparty,
                unsynced,
                since,
                limit,
            }) => activity::answer(
                &self.ix,
                &net(),
                &self.data,
                &self.db,
                &activity::Ask {
                    wallets,
                    direction,
                    counterparty,
                    unsynced,
                    since,
                    limit,
                },
            )
            .map_err(|s| (s.code.to_string(), s.message)),
            _ => Ok(Value::Null),
        }
    }
}

/// What a question's answer must be.
enum Want {
    /// An amount: a result cell equal to one of the references' first cells (gwei), read as
    /// gwei, ETH or wei; the shown sentence must carry it in ETH.
    Gwei(&'static [&'static str]),
    /// A count: a result cell equal to one of the references.
    Count(&'static [&'static str]),
    /// A name or address: a result cell containing it (lowercase).
    Text(&'static [&'static str]),
    /// A time: a cell equal to the reference's Unix seconds, or its `YYYY-MM-DD HH:MM` text.
    Time(&'static str),
    /// A list: exactly these hashes (a reference's first column), as history, activity or
    /// insight rows. `extra`: more rows are allowed (a list that also shows the other way).
    Hashes {
        reference: &'static str,
        extra: bool,
    },
    /// An action or a status read, checked on the request.
    Request(fn(&Value) -> bool),
}

struct Case {
    q: &'static str,
    want: Want,
}

const fn case(q: &'static str, want: Want) -> Case {
    Case { q, want }
}

// The references, over the view every total reads.
const OUT: &str = "direction = 'out' AND asset = 'ETH' AND status IN ('sent','confirmed')";
macro_rules! out_sum {
    ($extra:literal) => {
        concat!(
            "SELECT coalesce(sum(amount_gwei),0) FROM all_transfers WHERE direction = 'out' AND asset = 'ETH' AND status IN ('sent','confirmed') ",
            $extra
        )
    };
}
macro_rules! in_sum {
    ($extra:literal) => {
        concat!(
            "SELECT coalesce(sum(amount_gwei),0) FROM all_transfers WHERE direction = 'in' AND asset = 'ETH' AND status IN ('sent','confirmed') ",
            $extra
        )
    };
}
const LAST_OUT: &str = "SELECT coalesce(sum(amount_gwei),0) FROM (SELECT amount_gwei FROM all_transfers WHERE direction = 'out' AND status IN ('sent','confirmed') ORDER BY at DESC LIMIT ";

fn cases() -> Vec<Case> {
    use Want::*;
    vec![
        // What the user asked in the bug report.
        case(
            "how much did i spend in the last 2 transactions",
            Gwei(&[
                "SELECT coalesce(sum(amount_gwei),0) FROM (SELECT amount_gwei FROM all_transfers WHERE direction = 'out' AND status IN ('sent','confirmed') ORDER BY at DESC LIMIT 2)",
            ]),
        ),
        case(
            "how much did i spent in the last transactions",
            Gwei(&[
                "SELECT coalesce(sum(amount_gwei),0) FROM (SELECT amount_gwei FROM all_transfers WHERE direction = 'out' AND status IN ('sent','confirmed') ORDER BY at DESC LIMIT 1)",
            ]),
        ),
        case(
            "can you list the transactions of expenditure to me",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE direction = 'out'",
                extra: false,
            },
        ),
        case(
            "what are my latest 2 transactions",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers ORDER BY at DESC LIMIT 2",
                extra: false,
            },
        ),
        // Spending totals.
        case("how much have I spent in total", Gwei(&[out_sum!("")])),
        case("what's my total expenditure so far", Gwei(&[out_sum!("")])),
        case(
            "how much ETH did I send out altogether",
            Gwei(&[out_sum!("")]),
        ),
        case(
            "how much did I spend this week",
            Gwei(&[
                out_sum!("AND at >= unixepoch('now','-7 days')"),
                out_sum!("AND at >= unixepoch('now','weekday 1','-7 days','start of day')"),
            ]),
        ),
        case(
            "how much did I spend in the last 3 days",
            Gwei(&[out_sum!("AND at >= unixepoch('now','-3 days')")]),
        ),
        case(
            "how much did i spend in the past 24 hours",
            Gwei(&[out_sum!("AND at >= unixepoch('now','-1 day')")]),
        ),
        case(
            "how much have I spent today",
            Gwei(&[out_sum!("AND at >= unixepoch('now','start of day')")]),
        ),
        case(
            "what did I spend this month",
            Gwei(&[out_sum!("AND at >= unixepoch('now','start of month')")]),
        ),
        case(
            "how much have I paid rahul",
            Gwei(&[out_sum!("AND counterparty_name = 'rahul'")]),
        ),
        case(
            "total money sent to rahul",
            Gwei(&[out_sum!("AND counterparty_name = 'rahul'")]),
        ),
        case(
            "how much did I spend on rent",
            Gwei(&[
                "SELECT coalesce(sum(t.amount_gwei),0) FROM transactions t JOIN transaction_tags g ON g.tx_id = t.tx_id WHERE g.tag_id = 'rent' AND t.status IN ('sent','confirmed')",
            ]),
        ),
        case(
            "how much did my last 3 payments add up to",
            Gwei(&[
                "SELECT coalesce(sum(amount_gwei),0) FROM (SELECT amount_gwei FROM all_transfers WHERE direction = 'out' AND status IN ('sent','confirmed') ORDER BY at DESC LIMIT 3)",
            ]),
        ),
        case(
            "sum of my last two outgoing transfers",
            Gwei(&[
                "SELECT coalesce(sum(amount_gwei),0) FROM (SELECT amount_gwei FROM all_transfers WHERE direction = 'out' AND status IN ('sent','confirmed') ORDER BY at DESC LIMIT 2)",
            ]),
        ),
        case(
            "how much was my last payment",
            Gwei(&[
                "SELECT amount_gwei FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT 1",
            ]),
        ),
        case(
            "what was the amount of my most recent transaction",
            Gwei(&[
                "SELECT amount_gwei FROM all_transfers ORDER BY at DESC LIMIT 1",
                "SELECT amount_gwei FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT 1",
            ]),
        ),
        case(
            "how much gas have I paid in fees",
            Gwei(&[
                "SELECT coalesce(sum(CAST(gas_cost_wei AS INTEGER)),0) / 1000000000 FROM transactions",
            ]),
        ),
        // Receiving.
        case("how much did I receive", Gwei(&[in_sum!("")])),
        case("how much money came into my wallet", Gwei(&[in_sum!("")])),
        case(
            "how much has rahul sent me",
            Gwei(&[in_sum!("AND counterparty_name = 'rahul'")]),
        ),
        case(
            "total incoming this week",
            Gwei(&[
                in_sum!("AND at >= unixepoch('now','-7 days')"),
                in_sum!("AND at >= unixepoch('now','weekday 1','-7 days','start of day')"),
            ]),
        ),
        case(
            "how much did I get in my last 2 incoming transfers",
            Gwei(&[
                "SELECT coalesce(sum(amount_gwei),0) FROM (SELECT amount_gwei FROM all_transfers WHERE direction = 'in' ORDER BY at DESC LIMIT 2)",
            ]),
        ),
        case(
            "how much ETH did 0xa42ddecd827be2f65509b2c02b779996cbf392b7 send me",
            Gwei(&[in_sum!(
                "AND counterparty_address = '0xa42ddecd827be2f65509b2c02b779996cbf392b7'"
            )]),
        ),
        case(
            "what's my net flow, received minus spent",
            Gwei(&[
                "SELECT coalesce(sum(CASE WHEN direction = 'in' THEN amount_gwei ELSE -amount_gwei END),0) FROM all_transfers WHERE status IN ('sent','confirmed')",
            ]),
        ),
        // Counts.
        case(
            "how many transactions do I have in total",
            Count(&["SELECT count(*) FROM all_transfers WHERE status IN ('sent','confirmed')"]),
        ),
        case(
            "how many payments have I made",
            Count(&["SELECT count(*) FROM all_transfers WHERE direction = 'out'"]),
        ),
        case(
            "how many payments did I receive",
            Count(&["SELECT count(*) FROM all_transfers WHERE direction = 'in'"]),
        ),
        case(
            "how many times did I pay rahul",
            Count(&[
                "SELECT count(*) FROM all_transfers WHERE direction = 'out' AND counterparty_name = 'rahul'",
            ]),
        ),
        case(
            "number of transactions this week",
            Count(&[
                "SELECT count(*) FROM all_transfers WHERE at >= unixepoch('now','-7 days')",
                "SELECT count(*) FROM all_transfers WHERE at >= unixepoch('now','weekday 1','-7 days','start of day')",
                "SELECT count(*) FROM all_transfers WHERE direction = 'out' AND at >= unixepoch('now','-7 days')",
            ]),
        ),
        // Extremes and rankings.
        case(
            "what is my biggest payment",
            Gwei(&["SELECT max(amount_gwei) FROM all_transfers WHERE direction = 'out'"]),
        ),
        case(
            "what's the largest amount I ever received",
            Gwei(&["SELECT max(amount_gwei) FROM all_transfers WHERE direction = 'in'"]),
        ),
        case(
            "what's my smallest payment",
            Gwei(&["SELECT min(amount_gwei) FROM all_transfers WHERE direction = 'out'"]),
        ),
        case(
            "what's the average amount I send per payment",
            Gwei(&["SELECT avg(amount_gwei) FROM all_transfers WHERE direction = 'out'"]),
        ),
        case("who did I send the most ETH to", Text(&[OTHER])),
        case("who sends me the most money", Text(&[OTHER])),
        case("which saved payee have I paid the most", Text(&["rahul"])),
        case("which tag did I spend the most on", Text(&["rent"])),
        case(
            "when did I last pay rahul",
            Time(
                "SELECT at FROM all_transfers WHERE direction = 'out' AND counterparty_name = 'rahul' ORDER BY at DESC LIMIT 1",
            ),
        ),
        case(
            "when did I last receive money",
            Time("SELECT at FROM all_transfers WHERE direction = 'in' ORDER BY at DESC LIMIT 1"),
        ),
        // Lists.
        case(
            "list the transactions of expenditure to me",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE direction = 'out'",
                extra: false,
            },
        ),
        case(
            "show my expenses",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE direction = 'out'",
                extra: false,
            },
        ),
        case(
            "show me all my outgoing payments",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE direction = 'out'",
                extra: false,
            },
        ),
        case(
            "show my last 5 transactions",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers ORDER BY at DESC LIMIT 5",
                extra: false,
            },
        ),
        case(
            "show me the last transaction",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers ORDER BY at DESC LIMIT 1",
                extra: false,
            },
        ),
        case(
            "give me my recent transactions",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers",
                extra: false,
            },
        ),
        case(
            "show me my incoming transactions",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE direction = 'in'",
                extra: false,
            },
        ),
        case(
            "list the money I received",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE direction = 'in'",
                extra: false,
            },
        ),
        case(
            "what was my last incoming transaction",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE direction = 'in' ORDER BY at DESC LIMIT 1",
                extra: false,
            },
        ),
        case(
            "list my payments to rahul",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE direction = 'out' AND counterparty_name = 'rahul'",
                extra: false,
            },
        ),
        case(
            "show everything between me and rahul",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE counterparty_name = 'rahul'",
                extra: false,
            },
        ),
        case(
            "show my transactions from the last 3 days",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE at >= unixepoch('now','-3 days')",
                extra: false,
            },
        ),
        case(
            "what did I spend on food",
            Gwei(&[
                "SELECT coalesce(sum(t.amount_gwei),0) FROM transactions t JOIN transaction_tags g ON g.tx_id = t.tx_id WHERE g.tag_id = 'food'",
            ]),
        ),
        case(
            "list my food payments",
            Hashes {
                reference: "SELECT t.tx_hash FROM transactions t JOIN transaction_tags g ON g.tx_id = t.tx_id WHERE g.tag_id = 'food'",
                extra: false,
            },
        ),
        case(
            "show my transactions this month",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE at >= unixepoch('now','start of month')",
                extra: false,
            },
        ),
        case(
            "show payments above 1 ETH",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE direction = 'out' AND amount_gwei > 1000000000",
                extra: false,
            },
        ),
        // Held out: phrasings unlike the prompt's examples, typos included.
        case(
            "sum up my last 4 payments",
            Gwei(&[
                "SELECT coalesce(sum(amount_gwei),0) FROM (SELECT amount_gwei FROM all_transfers WHERE direction = 'out' AND status IN ('sent','confirmed') ORDER BY at DESC LIMIT 4)",
            ]),
        ),
        case(
            "how much did i pay to parth",
            Gwei(&[out_sum!("AND counterparty_name = 'parth'")]),
        ),
        case(
            "how much money did anshika get from me",
            Gwei(&[out_sum!("AND counterparty_name = 'anshika'")]),
        ),
        case(
            "total ETH received in the last 2 days",
            Gwei(&[in_sum!("AND at >= unixepoch('now','-2 days')")]),
        ),
        case(
            "count of incoming transfers",
            Count(&["SELECT count(*) FROM all_transfers WHERE direction = 'in'"]),
        ),
        case(
            "how many transfers did I make to rahul this week",
            Count(&[
                "SELECT count(*) FROM all_transfers WHERE direction = 'out' AND counterparty_name = 'rahul' AND at >= unixepoch('now','-7 days')",
                "SELECT count(*) FROM all_transfers WHERE direction = 'out' AND counterparty_name = 'rahul' AND at >= unixepoch('now','weekday 1','-7 days','start of day')",
            ]),
        ),
        case(
            "what's the most I've paid rahul in one go",
            Gwei(&[
                "SELECT max(amount_gwei) FROM all_transfers WHERE direction = 'out' AND counterparty_name = 'rahul'",
            ]),
        ),
        case(
            "average incoming amount",
            Gwei(&["SELECT avg(amount_gwei) FROM all_transfers WHERE direction = 'in'"]),
        ),
        case(
            "how mcuh did i spend on travel",
            Gwei(&[
                "SELECT coalesce(sum(t.amount_gwei),0) FROM transactions t JOIN transaction_tags g ON g.tx_id = t.tx_id WHERE g.tag_id = 'travel'",
            ]),
        ),
        case(
            "how much did i spend in my previous transaction",
            Gwei(&[
                "SELECT amount_gwei FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT 1",
            ]),
        ),
        case(
            "tell me the total of my last 3 outgoing transactions",
            Gwei(&[
                "SELECT coalesce(sum(amount_gwei),0) FROM (SELECT amount_gwei FROM all_transfers WHERE direction = 'out' AND status IN ('sent','confirmed') ORDER BY at DESC LIMIT 3)",
            ]),
        ),
        case(
            "how many eth have i recieved till now",
            Gwei(&[in_sum!("")]),
        ),
        case(
            "whats my spending today",
            Gwei(&[
                out_sum!("AND at >= unixepoch('now','start of day')"),
                out_sum!("AND at >= unixepoch('now','-1 day')"),
            ]),
        ),
        case(
            "when was the last time kabir paid me",
            Time(
                "SELECT at FROM all_transfers WHERE direction = 'in' AND counterparty_name = 'kabir' ORDER BY at DESC LIMIT 1",
            ),
        ),
        case("who was my last payment to", Text(&["rahul"])),
        case(
            "show me 3 most recent transactions",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers ORDER BY at DESC LIMIT 3",
                extra: false,
            },
        ),
        case(
            "display my outgoing transfers",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE direction = 'out'",
                extra: false,
            },
        ),
        case(
            "show me what I received from rahul",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE direction = 'in' AND counterparty_name = 'rahul'",
                extra: false,
            },
        ),
        case(
            "list all my transactions",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers",
                extra: false,
            },
        ),
        case(
            "what were my last two payments",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT 2",
                extra: false,
            },
        ),
        case(
            "show transfers in the last 24 hours",
            Hashes {
                reference: "SELECT tx_hash FROM all_transfers WHERE at >= unixepoch('now','-1 day')",
                extra: false,
            },
        ),
        case(
            "pay 0.02 to anshika and 0.01 to parth",
            Request(|v| v["intent"] == "pay" && v["payees"] == json!(["anshika", "parth"])),
        ),
        case(
            "what's left on rahul's weekly cap",
            Request(|v| v["intent"] == "status"),
        ),
        case(
            "send 0.05 eth to 0x90F79bf6EB2c4f870365E785982E1f101E93b906",
            Request(|v| {
                v["intent"] == "pay"
                    && v["payees"][0].as_str().is_some_and(|p| {
                        p.eq_ignore_ascii_case("0x90F79bf6EB2c4f870365E785982E1f101E93b906")
                    })
            }),
        ),
        // Status.
        case("what's my balance", Request(|v| v["intent"] == "status")),
        case(
            "how much can I still send rahul this week",
            Request(|v| v["intent"] == "status"),
        ),
        case("show my saved payees", Request(|v| v["intent"] == "status")),
        case(
            "what are my spending limits",
            Request(|v| v["intent"] == "status"),
        ),
        case(
            "do I have any recurring payments",
            Request(|v| v["intent"] == "status"),
        ),
        case(
            "show my payment requests",
            Request(|v| v["intent"] == "status"),
        ),
        // The chain itself.
        case(
            "has kabir paid me",
            Request(|v| v["intent"] == "activity" && v["counterparty"] == "kabir"),
        ),
        case(
            "show transactions that are not in my history",
            Request(|v| v["intent"] == "activity" && v["unsynced"] == true),
        ),
        // Actions: only the request is checked; nothing is sent.
        case(
            "send rahul 0.01 eth for rent",
            Request(|v| {
                v["intent"] == "pay"
                    && v["payees"] == json!(["rahul"])
                    && v["amounts"] == json!(["0.01"])
            }),
        ),
        case(
            "pay parth 0.05",
            Request(|v| v["intent"] == "pay" && v["payees"] == json!(["parth"])),
        ),
        case(
            "ask anshika to pay me 0.2 eth",
            Request(|v| v["intent"] == "request" && v["counterparty"] == "anshika"),
        ),
        case(
            "set rahul's weekly limit to 2 eth",
            Request(|v| v["intent"] == "config"),
        ),
        case(
            "pay kabir 0.01 every week for 4 weeks",
            Request(|v| v["intent"] == "recurring"),
        ),
        case("switch to sepolia", Request(|v| v["intent"] == "network")),
    ]
}

/// Numbers in a result: numeric cells and numeric strings.
fn numbers(data: &Value) -> Vec<f64> {
    let mut out = Vec::new();
    fn walk(v: &Value, out: &mut Vec<f64>) {
        match v {
            Value::Number(n) => out.extend(n.as_f64()),
            Value::String(s) => out.extend(s.trim().parse::<f64>().ok()),
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    walk(&data["rows"], &mut out);
    out
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1.0 + b.abs() * 1e-9
}

/// Every string in a result, lowercase.
fn strings(data: &Value) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.to_ascii_lowercase()),
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(o) => o.values().for_each(|x| walk(x, out)),
            Value::Number(n) => out.push(n.to_string()),
            _ => {}
        }
    }
    walk(data, &mut out);
    out
}

/// The hashes a list answer shows: history rows, activity rows or an insight's cells.
fn hashes(data: &Value) -> Vec<String> {
    // A history answer is the list itself; activity and insight answers hold `rows`.
    let rows = if data.is_array() {
        data.clone()
    } else {
        data["rows"].clone()
    };
    let mut out: Vec<String> = strings(&rows)
        .into_iter()
        .filter(|s| s.len() == 66 && s.starts_with("0x"))
        .collect();
    out.sort();
    out.dedup();
    out
}

fn eth_text(gwei: f64) -> String {
    let g = gwei.round() as i64;
    let frac = format!("{:09}", g.rem_euclid(1_000_000_000));
    let frac = frac.trim_end_matches('0');
    let whole = g.div_euclid(1_000_000_000);
    if frac.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{frac}")
    }
}

/// One question through the model and the engine, as the wallet does it. Ok: what the user
/// got. Err: why it is wrong.
fn ask(model: &Llm, sys: &str, fx: &Fixture, c: &Case) -> Result<String, String> {
    let chat = |text: &str| -> Result<String, String> {
        model
            .chat(
                &[
                    json!({"role": "system", "content": sys}),
                    json!({"role": "user", "content": text}),
                ],
                true,
            )
            .map_err(|e| format!("model: {e:#}"))
    };
    let mut text = c.q.to_string();
    let mut retried = false;
    let (req, data) = loop {
        let content = chat(&text)?;
        let req = match llm::reply(&content, Some("savings")) {
            Reply::Submit(v) => v,
            other => return Err(format!("not one request: {other:?} from {content}")),
        };
        match fx.run(&req) {
            Ok(data) => break (req, data),
            Err((code, msg)) if !retried && matches!(code.as_str(), "bad_request" | "refused") => {
                retried = true;
                let what = match req["intent"].as_str() {
                    Some("insight") => format!("Your SQL `{}`", req["sql"].as_str().unwrap_or("")),
                    _ => format!("Your request {req}"),
                };
                let why = msg.split(" in SELECT").next().unwrap_or(&msg).to_string();
                eprintln!("    retry after {code}: {why}");
                text = llm::retry_prompt(c.q, &what, &why);
            }
            Err((code, msg)) => return Err(format!("{code}: {msg} for {req}")),
        }
    };
    let shown = format!("{req}");
    let intent = req["intent"].as_str().unwrap_or("");
    match &c.want {
        Want::Request(ok) => ok(&req).then_some(shown.clone()).ok_or(shown),
        Want::Gwei(refs) | Want::Count(refs) => {
            if intent != "insight" {
                return Err(format!("wanted insight: {shown}"));
            }
            let gwei = matches!(c.want, Want::Gwei(_));
            let cells = numbers(&data);
            let want: Vec<f64> = refs
                .iter()
                .map(|r| {
                    let v = fx.first(r);
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                        .unwrap_or(0.0)
                })
                .collect();
            let hit = want.iter().find(|w| {
                cells.iter().any(|c| {
                    if gwei {
                        close(*c, **w) || close(c * 1e9, **w) || close(c / 1e9, **w)
                    } else {
                        *c == **w
                    }
                })
            });
            let Some(w) = hit else {
                return Err(format!(
                    "got {} want {want:?}: {}",
                    data["rows"], req["sql"]
                ));
            };
            // The sentence the wallet shows under the table.
            let messages = llm::answer_messages(
                c.q,
                req["sql"].as_str().unwrap_or(""),
                &crate::in_eth(&data),
            );
            let said = model
                .chat(&messages, false)
                .map_err(|e| format!("model: {e:#}"))?;
            let needle = if gwei { eth_text(*w) } else { format!("{w}") };
            if gwei && !said.contains(&needle) && !said.contains(&format!("{:.4}", w / 1e9)) {
                return Err(format!(
                    "the sentence lacks {needle} ETH: {said:?} (sql {})",
                    req["sql"]
                ));
            }
            Ok(format!("{} -> {} | {said}", req["sql"], data["rows"]))
        }
        Want::Text(needles) => {
            let all = strings(&data);
            needles
                .iter()
                .any(|n| all.iter().any(|s| s.contains(&n.to_ascii_lowercase())))
                .then(|| format!("{} -> {}", req["sql"], data["rows"]))
                .ok_or_else(|| format!("{needles:?} not in {}: {shown}", data["rows"]))
        }
        Want::Time(r) => {
            let at = fx.first(r).as_i64().unwrap_or(0);
            let text = policy_engine::storage::utc(at).unwrap_or_default();
            let all = strings(&data);
            let ok = all.iter().any(|s| {
                s.parse::<i64>().is_ok_and(|n| (n - at).abs() <= 10) || s.starts_with(&text[..16])
            });
            ok.then(|| format!("{} -> {}", req["sql"], data["rows"]))
                .ok_or_else(|| format!("{text} not in {}: {shown}", data["rows"]))
        }
        Want::Hashes { reference, extra } => {
            if !matches!(intent, "history" | "activity" | "insight") {
                return Err(format!("wanted a list: {shown}"));
            }
            let mut want = fx.column(reference);
            want.sort();
            want.dedup();
            let got = hashes(&data);
            let missing: Vec<_> = want.iter().filter(|h| !got.contains(h)).collect();
            let more: Vec<_> = got.iter().filter(|h| !want.contains(h)).collect();
            if missing.is_empty() && (*extra || more.is_empty()) {
                Ok(format!("{shown}: {} rows", got.len()))
            } else {
                let n = |v: &[&String]| {
                    v.iter()
                        .map(|h| u8::from_str_radix(&h[2..4], 16).unwrap_or(0))
                        .collect::<Vec<_>>()
                };
                Err(format!(
                    "missing {:?}, extra {:?}: {shown}",
                    n(&missing),
                    n(&more)
                ))
            }
        }
    }
}

/// The fixture is right before any model is asked: no EIP-7708 duplicates, each transfer once
/// in the view, the history's `direction`, and the last-N trap refused.
#[test]
fn the_fixture_reads_right_without_a_model() {
    let fx = fixture();
    assert!(*fx.ix.calls.borrow() >= 2);
    let n = fx.first("SELECT count(*) FROM chain_transfers");
    assert_eq!(
        n,
        json!(ROWS.len()),
        "one row per transfer, no token copies"
    );
    assert_eq!(
        fx.first("SELECT count(*) FROM all_transfers"),
        json!(ROWS.len())
    );
    assert_eq!(
        fx.first(&format!("{LAST_OUT}2)")),
        json!(2_100_000),
        "0.0001 + 0.002"
    );
    let e = fx
        .sql(&format!(
            "SELECT sum(amount_gwei) FROM all_transfers WHERE {OUT} ORDER BY at DESC LIMIT 2"
        ))
        .unwrap_err();
    assert!(format!("{e:#}").contains("subquery"), "{e:#}");
    let out = fx
        .run(&json!({"intent": "history", "direction": "out"}))
        .unwrap();
    assert!(
        (out.as_array().unwrap().iter())
            .all(|r| r["source"] == "engine" || r["direction"] == "out")
    );
    assert_eq!(out.as_array().unwrap().len(), 6);
    let inn = fx
        .run(&json!({"intent": "history", "direction": "in"}))
        .unwrap();
    assert_eq!(inn.as_array().unwrap().len(), 3);
    assert!(
        (inn.as_array().unwrap().iter()).all(|r| r["direction"] == "in"),
        "{inn:#}"
    );
    // A transfer the engine sent is listed once, as the engine's.
    let all = fx.run(&json!({"intent": "history"})).unwrap();
    let mut seen: Vec<_> = (all.as_array().unwrap().iter())
        .map(|r| r["txHash"].as_str().unwrap().to_string())
        .collect();
    let n = seen.len();
    seen.sort();
    seen.dedup();
    assert_eq!((n, seen.len()), (ROWS.len(), ROWS.len()), "{all:#}");
}

#[test]
#[ignore]
fn eval() {
    let model = Llm::from_env().expect("no model: set WALLET_LLM=ollama or GROQ_API_KEY");
    let fx = fixture();
    let directory = store::names(&fx.data);
    let schema = query::answer(&Query::Schema, &fx.store, &fx.db, CHAIN).unwrap();
    let tags = query::answer(&Query::Tags, &fx.store, &fx.db, CHAIN).unwrap();
    let sys = llm::system(&directory, &schema, &tags, Some("savings"));
    let only = std::env::var("EVAL_ONLY").ok();
    let mut failed = Vec::new();
    let mut n = 0;
    eprintln!("model: {} {}", model.provider, model.model);
    for c in cases() {
        if only.as_deref().is_some_and(|o| !c.q.contains(o)) {
            continue;
        }
        n += 1;
        match ask(&model, &sys, &fx, &c) {
            Ok(got) => eprintln!("ok   {}\n     {got}", c.q),
            Err(e) => {
                eprintln!("FAIL {}\n     {e}", c.q);
                failed.push(c.q);
            }
        }
    }
    eprintln!("\n{}/{n} right; wrong: {failed:#?}", n - failed.len());
    assert!(failed.is_empty(), "{} of {n} wrong", failed.len());
}
