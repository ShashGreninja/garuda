//! f03_cli_test. `query`: read-only answers for the pipeline, as JSON on stdout (D69).
//!
//! Answers only while `pipeline allow` is on. Nothing here writes: the store is read without
//! its lock (`store::load`) and the history through `storage::Reader`'s read-only connection.
//! The model writes the SQL for `query sql` from `query schema`; the rows go to the user,
//! never back to the model (that rule is the pipeline's to keep).

use std::path::Path;
use std::time::{Duration, Instant};

use alloy_primitives::U256;
use anyhow::{Context, Result, bail};
use clap::Subcommand;
use rusqlite::Connection;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::ValueRef;
use serde_json::{Value, json};

use crate::input::fmt_eth;
use crate::store::{self, Data};
use crate::{cast, storage};

#[derive(Subcommand)]
pub enum QueryCmd {
    /// Run one read-only SELECT on the history (tables: transactions, tags, transaction_tags)
    Sql { sql: String },
    /// The history tables' schema and notes, for the model that writes `query sql`
    Schema,
    /// Saved payees with their caps and what is left of each weekly cap
    Caps {
        #[arg(long, default_value = "sepolia")]
        network: String,
    },
    /// Saved wallet and payee names with their addresses
    Directory,
}

/// Tables a query may read. `attachments` (file paths) and `meta` are left out.
const TABLES: &[&str] = &["transactions", "tags", "transaction_tags"];

/// Scalar and aggregate functions a query may call. No `load_extension`, no table-valued
/// functions, nothing that reads files.
const FUNCTIONS: &[&str] = &[
    "abs",
    "avg",
    "coalesce",
    "count",
    "date",
    "datetime",
    "glob",
    "group_concat",
    "ifnull",
    "iif",
    "instr",
    "julianday",
    "length",
    "like",
    "lower",
    "max",
    "min",
    "nullif",
    "printf",
    "replace",
    "round",
    "strftime",
    "substr",
    "substring",
    "sum",
    "time",
    "total",
    "trim",
    "unixepoch",
    "upper",
];

pub const MAX_ROWS: usize = 1000;
const TIME_LIMIT: Duration = Duration::from_secs(2);

const NOTES: &str = "Write exactly one SELECT. Only the tables above can be read.
Amounts: amount_atomic and the *_wei columns are exact wei stored as TEXT; never SUM or compare them. \
Use amount_gwei (INTEGER, rounded up; 1 ETH = 1000000000 gwei) for sums and comparisons, and name \
such result columns *_gwei.
Money that moved: status IN ('sent','confirmed'). 'pending' is unsettled; 'reverted', 'abandoned' \
and 'dropped' moved nothing.
Times: occurred_at and created_at are Unix seconds, UTC. Use datetime(occurred_at, 'unixepoch') \
or occurred_at >= unixepoch('2026-11-01').
Names: payee_name is NULL for a payee that isn't saved; payee_address is always set. Tags join \
through transaction_tags.tag_id = tags.tag_id.";

pub fn run(cmd: QueryCmd, store_path: &Path, db_path: &Path) -> Result<()> {
    let data = store::load(store_path)?;
    if !data.pipeline_reads {
        bail!("pipeline reads are off; turn them on with `pe pipeline allow`");
    }
    let out = match cmd {
        QueryCmd::Sql { sql } => {
            let mut conn = storage::Reader::open(db_path)?.into_connection();
            sandbox(&mut conn)?;
            select(&conn, &sql)?
        }
        QueryCmd::Schema => schema(&storage::Reader::open(db_path)?.into_connection())?,
        QueryCmd::Caps { network } => caps(&data, cast::network(&network)?.chain_id, store::now()),
        QueryCmd::Directory => store::names(&data),
    };
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

fn schema(conn: &Connection) -> Result<Value> {
    let mut stmt =
        conn.prepare("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1")?;
    let tables = TABLES
        .iter()
        .map(|t| stmt.query_row([t], |r| r.get::<_, String>(0)))
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({ "tables": tables, "notes": NOTES }))
}

/// Read-only connection (already `query_only`), plus: an authorizer that allows only SELECT,
/// reads of `TABLES` and calls to `FUNCTIONS`, and a time limit.
fn sandbox(conn: &mut Connection) -> Result<()> {
    conn.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Select | AuthAction::Recursive => Authorization::Allow,
        AuthAction::Read { table_name, .. }
            if ctx.database_name == Some("main") && TABLES.contains(&table_name) =>
        {
            Authorization::Allow
        }
        AuthAction::Function { function_name }
            if FUNCTIONS.contains(&function_name.to_ascii_lowercase().as_str()) =>
        {
            Authorization::Allow
        }
        _ => Authorization::Deny,
    }))?;
    let start = Instant::now();
    conn.progress_handler(1000, Some(move || start.elapsed() > TIME_LIMIT))?;
    Ok(())
}

/// One statement only: rusqlite refuses a second one after the first.
fn select(conn: &Connection, sql: &str) -> Result<Value> {
    let mut stmt = conn.prepare(sql).context("query refused")?;
    if !stmt.readonly() {
        bail!("query refused: only SELECT is allowed");
    }
    let columns: Vec<String> = stmt.column_names().map(str::to_string).collect();
    let mut rows = stmt.query([]).context("query refused")?;
    let mut out = Vec::new();
    let mut truncated = false;
    while let Some(row) = rows.next().context("query stopped")? {
        if out.len() == MAX_ROWS {
            truncated = true;
            break;
        }
        let cells = (0..columns.len())
            .map(|i| {
                Ok(match row.get_ref(i)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(n) => json!(n),
                    ValueRef::Real(f) => json!(f),
                    ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                    ValueRef::Blob(b) => json!(alloy_primitives::hex::encode(b)),
                })
            })
            .collect::<rusqlite::Result<Vec<_>>>()?;
        out.push(cells);
    }
    Ok(json!({ "columns": columns, "rows": out, "truncated": truncated }))
}

fn caps(data: &Data, chain_id: u64, now: u64) -> Value {
    let eth = |w: Option<U256>| w.map(fmt_eth);
    let payees: Vec<Value> = data
        .payees
        .iter()
        .map(|p| {
            let spent = data.week_total(p.address, chain_id, now);
            json!({
                "name": p.name,
                "address": p.address,
                "tx_cap_eth": eth(p.tx_cap_wei),
                "weekly_cap_eth": eth(p.weekly_cap_wei),
                "week_total_eth": fmt_eth(spent),
                "weekly_left_eth": eth(p.weekly_cap_wei.map(|c| c.saturating_sub(spent))),
            })
        })
        .collect();
    json!({ "chain_id": chain_id, "payees": payees })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::Address;

    /// A history DB with one row, opened the way `query sql` opens it.
    fn plain(tag: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("pe-query-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("h.db");
        let mut w = storage::Writer::open(&path).unwrap();
        w.add_tag("rent").unwrap();
        storage::Reader::open(&path).unwrap().into_connection()
    }

    fn conn(tag: &str) -> Connection {
        let mut c = plain(tag);
        sandbox(&mut c).unwrap();
        c
    }

    #[test]
    fn select_runs() {
        let c = conn("ok");
        let v = select(&c, "SELECT tag_id, count(*) AS n FROM tags GROUP BY 1").unwrap();
        assert_eq!(v["columns"], json!(["tag_id", "n"]));
        assert!(v["rows"].as_array().unwrap().contains(&json!(["rent", 1])));
        assert_eq!(v["truncated"], json!(false));
        select(
            &c,
            "SELECT coalesce(sum(amount_gwei), 0) AS total_gwei FROM transactions \
             WHERE occurred_at >= unixepoch('2026-01-01')",
        )
        .unwrap();
    }

    #[test]
    fn everything_else_is_refused() {
        let c = conn("deny");
        for sql in [
            "INSERT INTO tags VALUES ('x','x',1,0)",
            "DELETE FROM tags",
            "UPDATE tags SET is_active = 0",
            "SELECT 1; DELETE FROM tags",
            "SELECT 1; SELECT 2",
            "ATTACH DATABASE '/tmp/x.db' AS x",
            "PRAGMA query_only = OFF",
            "SELECT * FROM attachments",
            "SELECT path FROM attachments",
            "SELECT * FROM meta",
            "SELECT sql FROM sqlite_master",
            "SELECT load_extension('x')",
            "SELECT * FROM pragma_table_info('tags')",
            "SELECT * FROM json_each('[1]')",
            "CREATE TABLE t (x)",
        ] {
            assert!(select(&c, sql).is_err(), "{sql}");
        }
    }

    #[test]
    fn runaway_query_is_stopped_and_rows_are_capped() {
        let c = conn("limit");
        let t = Instant::now();
        let r = select(
            &c,
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) \
             SELECT count(*) FROM n",
        );
        assert!(r.is_err());
        assert!(t.elapsed() < TIME_LIMIT * 3);

        let c = conn("rows");
        let v = select(
            &c,
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n LIMIT 5000) \
             SELECT i FROM n",
        )
        .unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), MAX_ROWS);
        assert_eq!(v["truncated"], json!(true));
    }

    #[test]
    fn schema_lists_only_allowed_tables() {
        let v = schema(&plain("schema")).unwrap();
        let text = v["tables"].to_string();
        assert!(text.contains("amount_gwei") && text.contains("transaction_tags"));
        assert!(!text.contains("attachments"));
    }

    #[test]
    fn caps_show_what_is_left() {
        let mut d = Data::default();
        let a = Address::repeat_byte(1);
        d.add_payee(store::Payee {
            name: "vinay".into(),
            address: a,
            tx_cap_wei: None,
            weekly_cap_wei: Some(U256::from(10u64).pow(U256::from(17u64))),
        })
        .unwrap();
        d.ledger.push(store::LedgerEntry {
            id: 1,
            chain_id: 1,
            payee: a,
            wei: U256::from(4u64) * U256::from(10u64).pow(U256::from(16u64)),
            timestamp: 100,
            status: store::Status::Sent,
            tx_hash: None,
            overridden: false,
            request: None,
        });
        let v = caps(&d, 1, 200);
        let p = &v["payees"][0];
        assert_eq!(p["weekly_cap_eth"], json!("0.1"));
        assert_eq!(p["week_total_eth"], json!("0.04"));
        assert_eq!(p["weekly_left_eth"], json!("0.06"));
        assert_eq!(p["tx_cap_eth"], Value::Null);
    }

    #[test]
    fn refused_while_switch_is_off() {
        let dir = std::env::temp_dir().join(format!("pe-query-{}-off", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = dir.join("store.json");
        let err = run(QueryCmd::Directory, &store, &dir.join("h.db")).unwrap_err();
        assert!(err.to_string().contains("pipeline allow"));
    }
}
