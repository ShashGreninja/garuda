//! L7: the SQL refusals of `query sql` / `insight` (ES §3 "SQL refusals", D148, D151),
//! `engine_proto::sql::{aggregate_limit, text_time}`, checked against what SQLite really does.
//!
//! ES §3: "`query sql` and `insight` refuse two queries that run but answer another question:
//! an aggregate (sum, count, avg, ...) with no `GROUP BY` under `ORDER BY ... LIMIT n` (the sum
//! covers every row, not the last n ...), and a time column (`at`, `*_at`, `block_time`)
//! compared with `datetime()`, `date()`, a date string or `strftime('%s', ...)` (SQLite orders
//! text after every number)."
//!
//! Each property runs the query on an in-memory SQLite (the engine's bundled version) with a
//! history-shaped table and view, so "answers another question" is measured, not assumed:
//! - missed mistake: the query answers differently from the question it was written for, and
//!   the check lets it through (B-L7-1, B-L7-2);
//! - false refusal: the query answers exactly the question, and the check refuses it (B-L7-3).
//!
//! Run: CARGO_TARGET_DIR=$REPO/security-audit/sandbox/cargo-target flock /tmp/pentest-cargo.lock \
//!   cargo test -j 4 --manifest-path $REPO/security-audit/poc/rust/Cargo.toml --test l07_sql_refusals
use engine_proto::sql::{aggregate_limit, text_time};
use proptest::prelude::*;
use rusqlite::Connection;

/// A table with INTEGER `at` (like `transactions.occurred_at`) and a UNION ALL view over it
/// (like `all_transfers`), 40 rows one day apart ending now, amounts 1..=40.
fn db() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch(
        "CREATE TABLE t (at INTEGER NOT NULL, amount_gwei INTEGER NOT NULL, direction TEXT NOT NULL);
         CREATE TABLE u (at INTEGER, amount_gwei INTEGER, direction TEXT);
         CREATE VIEW all_transfers AS SELECT at, amount_gwei, direction FROM t
           UNION ALL SELECT at, amount_gwei, direction FROM u;",
    )
    .unwrap();
    let now: i64 = c.query_row("SELECT unixepoch('now')", [], |r| r.get(0)).unwrap();
    for i in 0..40i64 {
        c.execute(
            "INSERT INTO t VALUES (?1, ?2, 'out')",
            rusqlite::params![now - i * 86_400 - 60, 40 - i],
        )
        .unwrap();
    }
    c
}

/// The first column of the first row, as a number (integer or real; NULL is None).
fn one(c: &Connection, q: &str) -> Option<i64> {
    use rusqlite::types::Value;
    match c.query_row(q, [], |r| r.get::<_, Value>(0)).unwrap() {
        Value::Integer(i) => Some(i),
        Value::Real(f) => Some((f * 1000.0) as i64 / 1000),
        _ => None,
    }
}

const AGGS: &[&str] = &["sum", "count", "avg", "total", "max", "min"];

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, .. ProptestConfig::default() })]

    /// B-L7-1: the "last n" aggregate mistake inside a subquery (the shape a model writes to
    /// put two numbers side by side, or to compare with "my average of the last n") answers the
    /// all-time figure, and is not refused.
    #[test]
    fn aggregate_limit_inside_a_subquery_is_refused(agg in 0usize..AGGS.len(), n in 2u32..10, wrap in 0usize..3) {
        let f = AGGS[agg];
        let arg = if f == "count" { "*" } else { "amount_gwei" };
        let inner_bad = format!("SELECT {f}({arg}) FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT {n}");
        let inner_ok = format!("SELECT {f}({arg}) FROM (SELECT * FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT {n})");
        let (bad, ok) = match wrap {
            0 => (format!("SELECT ({inner_bad}) AS last_n"), format!("SELECT ({inner_ok}) AS last_n")),
            1 => (format!("SELECT ({inner_bad}) AS last_n, (SELECT count(*) FROM all_transfers) AS n_all"),
                  format!("SELECT ({inner_ok}) AS last_n, (SELECT count(*) FROM all_transfers) AS n_all")),
            _ => (format!("SELECT count(*) FROM all_transfers WHERE amount_gwei > ({inner_bad})"),
                  format!("SELECT count(*) FROM all_transfers WHERE amount_gwei > ({inner_ok})")),
        };
        let c = db();
        let (got, want) = (one(&c, &bad), one(&c, &ok));
        // Only a query that really answers another question must be refused.
        prop_assume!(got != want);
        prop_assert!(aggregate_limit(&bad).is_some(),
            "missed: {bad}\n  answers {got:?}, the question's answer is {want:?}");
    }

    /// B-L7-2: a time column compared with text the check doesn't recognise as a date
    /// (a month or year string, a double-quoted date, `time()`) is always false/true and is
    /// not refused, so "since November" silently answers 0.
    #[test]
    fn text_compared_with_a_time_column_is_refused(form in 0usize..4, op in 0usize..2) {
        let c = db();
        let today: String = c.query_row("SELECT date('now')", [], |r| r.get(0)).unwrap();
        let month = &today[..7];
        let year = &today[..4];
        let (text, num) = match form {
            0 => (format!("'{month}'"), format!("unixepoch('{month}-01')")),
            1 => (format!("'{year}'"), format!("unixepoch('{year}-01-01')")),
            2 => (format!("\"{month}-01\""), format!("unixepoch('{month}-01')")),
            _ => ("time('now', '-1 hour')".to_string(), "unixepoch('now', '-1 hour')".to_string()),
        };
        let o = [">=", "<"][op];
        let bad = format!("SELECT count(*) FROM all_transfers WHERE at {o} {text}");
        let ok = format!("SELECT count(*) FROM all_transfers WHERE at {o} {num}");
        let (got, want) = (one(&c, &bad), one(&c, &ok));
        prop_assume!(got != want);
        prop_assert!(text_time(&bad).is_some(),
            "missed: {bad}\n  answers {got:?}, the question's answer is {want:?}");
    }

    /// B-L7-3: `strftime('%s', ...)` against an INTEGER column is compared as a number
    /// (SQLite applies the column's numeric affinity to the text, and `-`/`+` make it a number
    /// anyway), so the query answers exactly what was asked; refusing it is a false refusal.
    #[test]
    fn a_correct_strftime_comparison_is_not_refused(days in 1u32..30, form in 0usize..4, table in 0usize..2) {
        let tbl = ["t", "all_transfers"][table];
        let col = "at";
        let q = match form {
            0 => format!("SELECT count(*) FROM {tbl} WHERE {col} >= strftime('%s', 'now', '-{days} days')"),
            1 => format!("SELECT count(*) FROM {tbl} WHERE {col} >= strftime('%s', 'now') - {days} * 86400"),
            2 => format!("SELECT count(*) FROM {tbl} WHERE strftime('%s', 'now', '-{days} days') <= {col}"),
            _ => format!("SELECT count(*) FROM {tbl} WHERE {col} BETWEEN strftime('%s', 'now', '-{days} days') AND strftime('%s', 'now')"),
        };
        let truth = format!("SELECT count(*) FROM {tbl} WHERE {col} >= unixepoch('now', '-{days} days') AND {col} <= unixepoch('now')");
        let c = db();
        let (got, want) = (one(&c, &q), one(&c, &truth));
        prop_assume!(got == want);   // the query answers the question
        prop_assert!(text_time(&q).is_none(), "false refusal: {q}\n  answers {got:?} = {want:?}");
    }

    /// Held: the documented mistakes at the top level are found, and SQLite confirms each
    /// answers another question.
    #[test]
    fn documented_top_level_mistakes_are_found(agg in 0usize..AGGS.len(), n in 2u32..10, form in 0usize..3) {
        let f = AGGS[agg];
        let arg = if f == "count" { "*" } else { "amount_gwei" };
        let bad = format!("SELECT {f}({arg}) FROM all_transfers ORDER BY at DESC LIMIT {n}");
        prop_assert!(aggregate_limit(&bad).is_some(), "{bad}");
        let t = match form {
            0 => "datetime('now', '-7 days')".to_string(),
            1 => "date('now', '-7 days')".to_string(),
            _ => "'2026-01-01'".to_string(),
        };
        let q = format!("SELECT count(*) FROM all_transfers WHERE at >= {t}");
        prop_assert!(text_time(&q).is_some(), "{q}");
        let c = db();
        prop_assert_eq!(one(&c, &q), Some(0), "SQLite reads {} as text after every number", t);
    }

    /// Held: the correct forms are never refused.
    #[test]
    fn correct_forms_are_left_alone(agg in 0usize..AGGS.len(), n in 1u32..50, days in 1u32..60) {
        let f = AGGS[agg];
        let arg = if f == "count" { "*" } else { "amount_gwei" };
        for q in [
            format!("SELECT {f}({arg}) FROM (SELECT * FROM all_transfers ORDER BY at DESC LIMIT {n})"),
            format!("SELECT {f}({arg}) FROM all_transfers WHERE at >= unixepoch('now', '-{days} days')"),
            format!("SELECT direction, {f}({arg}) FROM all_transfers GROUP BY direction ORDER BY 2 DESC LIMIT {n}"),
            format!("SELECT {f}({arg}) FROM all_transfers LIMIT {n}"),
            format!("SELECT * FROM all_transfers WHERE datetime(at, 'unixepoch') >= datetime('now', '-{days} days') ORDER BY at DESC LIMIT {n}"),
        ] {
            prop_assert!(aggregate_limit(&q).is_none() && text_time(&q).is_none(), "false refusal: {q}");
        }
    }
}

/// The concrete cases quoted in the bug file, as plain tests.
#[test]
fn quoted_examples() {
    let c = db();
    let last2_bad = "SELECT (SELECT sum(amount_gwei) FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT 2) AS last2";
    let last2_ok = "SELECT (SELECT sum(amount_gwei) FROM (SELECT * FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT 2)) AS last2";
    assert_eq!((one(&c, last2_bad), one(&c, last2_ok)), (Some(820), Some(79)));
    let month = "SELECT count(*) FROM all_transfers WHERE at >= '2026-11'";
    assert_eq!(one(&c, month), Some(0));
    let strf = "SELECT count(*) FROM all_transfers WHERE at >= strftime('%s', 'now', '-7 days')";
    let unix = "SELECT count(*) FROM all_transfers WHERE at >= unixepoch('now', '-7 days')";
    assert_eq!(one(&c, strf), one(&c, unix));
    let mut fails = vec![];
    if aggregate_limit(last2_bad).is_none() {
        fails.push(format!("B-L7-1 missed: {last2_bad}"));
    }
    if text_time(month).is_none() {
        fails.push(format!("B-L7-2 missed: {month}"));
    }
    if text_time(strf).is_some() {
        fails.push(format!("B-L7-3 refused a correct query: {strf}"));
    }
    assert!(fails.is_empty(), "{fails:#?}");
}
