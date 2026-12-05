//! One SQL mistake both sides of the socket must recognise: an aggregate with no `GROUP BY`
//! and a `LIMIT`, as in "how much did I spend in my last 2 transactions":
//!
//! ```sql
//! SELECT sum(amount_gwei) FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT 2
//! ```
//!
//! SQLite sums every matching row into one row first, and `ORDER BY ... LIMIT 2` then applies
//! to that single row, so the answer is the all-time total. The rows to sum must be chosen in
//! a subquery. The engine refuses such a query (`query sql`, `insight`) rather than answer a
//! different question; the wallet rewrites the model's SQL into the subquery form ([`repair`])
//! before it sends it. This is a lexical check of the top level only: anything it can't read
//! with confidence (a CTE, a compound SELECT, a window function, a join) is left alone.

/// The only history SELECT that the front ends may relay for payment replay.
pub fn is_payment_history(sql: &str, active_chain: u64) -> bool {
    let template =
        include_str!("../../../pipeline/engine/payment_history.sql").replace("\r\n", "\n");
    let (prefix, tail) = template
        .trim_end()
        .split_once("@chain@")
        .expect("history chain marker");
    let (middle, suffix) = tail.split_once("@offset@").expect("history offset marker");
    let Some((chain, offset)) = sql
        .strip_prefix(prefix)
        .and_then(|sql| sql.strip_suffix(suffix))
        .and_then(|sql| sql.split_once(middle))
    else {
        return false;
    };
    active_chain > 0
        && active_chain.to_string() == chain
        && offset.parse::<u32>().is_ok_and(|n| n.to_string() == offset)
}

#[cfg(test)]
mod payment_history_tests {
    use super::is_payment_history;

    #[test]
    fn only_fixed_payment_history_sql_is_accepted() {
        let template =
            include_str!("../../../pipeline/engine/payment_history.sql").replace("\r\n", "\n");
        let sql = template
            .trim_end()
            .replace("@chain@", "31337")
            .replace("@offset@", "1");
        assert!(is_payment_history(&sql, 31337));
        assert!(!is_payment_history(&sql, 11155111));
        assert!(!is_payment_history("SELECT * FROM transactions", 31337));
        assert!(!is_payment_history(
            &sql.replace("OFFSET 1", "OFFSET 1; SELECT 1"),
            31337
        ));
        assert!(!is_payment_history(
            &sql.replace("31337", "31337 OR 1"),
            31337
        ));
    }
}

/// What [`aggregate_limit`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AggregateLimit {
    /// The query with the limited rows chosen in a subquery first, when the shape allows it
    /// (one table, an `ORDER BY` that names no output column).
    pub rewrite: Option<String>,
}

impl AggregateLimit {
    /// The engine's refusal, with the rewrite as the example when there is one.
    pub fn message(&self) -> String {
        let mut m = String::from(
            "an aggregate (sum, count, avg, ...) without GROUP BY returns one row, so ORDER BY and LIMIT don't choose the rows it reads: it covers every matching row. Choose the rows in a subquery: SELECT sum(x) FROM (SELECT * FROM t WHERE ... ORDER BY at DESC LIMIT n)",
        );
        if let Some(r) = &self.rewrite {
            m.push_str(&format!("; here: {r}"));
        }
        m
    }
}

/// A word or a symbol at the query's top level, with its byte range.
#[derive(Debug)]
struct Tok {
    start: usize,
    end: usize,
    depth: usize,
}

/// The query's tokens with their parenthesis depth. Strings, quoted names and comments are
/// skipped (one token each, or none for a comment). None: unbalanced parentheses or quotes.
fn tokens(sql: &str) -> Option<Vec<Tok>> {
    let b = sql.as_bytes();
    let (mut i, mut depth, mut out) = (0, 0usize, Vec::new());
    while i < b.len() {
        let c = b[i];
        match c {
            b' ' | b'\t' | b'\n' | b'\r' => i += 1,
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let end = sql[i + 2..].find("*/")?;
                i += end + 4;
            }
            b'\'' | b'"' | b'`' | b'[' => {
                let close = if c == b'[' { b']' } else { c };
                let start = i;
                i += 1;
                loop {
                    if i >= b.len() {
                        return None;
                    }
                    if b[i] == close {
                        // '' inside a string is an escaped quote.
                        if close != b']' && b.get(i + 1) == Some(&close) {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                out.push(Tok {
                    start,
                    end: i,
                    depth,
                });
            }
            b'(' => {
                out.push(Tok {
                    start: i,
                    end: i + 1,
                    depth,
                });
                depth += 1;
                i += 1;
            }
            b')' => {
                depth = depth.checked_sub(1)?;
                out.push(Tok {
                    start: i,
                    end: i + 1,
                    depth,
                });
                i += 1;
            }
            c if c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80 => {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] >= 0x80)
                {
                    i += 1;
                }
                out.push(Tok {
                    start,
                    end: i,
                    depth,
                });
            }
            _ => {
                out.push(Tok {
                    start: i,
                    end: i + 1,
                    depth,
                });
                i += 1;
            }
        }
    }
    (depth == 0).then_some(out)
}

const AGGREGATES: &[&str] = &["sum", "count", "avg", "total", "group_concat", "min", "max"];

/// Finds the mistake in the module doc. None: the query doesn't have it (or isn't a shape this
/// check reads).
pub fn aggregate_limit(sql: &str) -> Option<AggregateLimit> {
    let sql = sql.trim().trim_end_matches(';').trim_end();
    let toks = tokens(sql)?;
    let word = |t: &Tok| sql[t.start..t.end].to_ascii_lowercase();
    // The top level's keywords, by their index in `toks`.
    let top = |k: &str| toks.iter().position(|t| t.depth == 0 && word(t) == k);
    if toks.first().map(word).as_deref() != Some("select") {
        return None;
    }
    for k in ["group", "union", "intersect", "except", "window", "over"] {
        if top(k).is_some() {
            return None;
        }
    }
    let (from, limit) = (top("from")?, top("limit")?);
    let order = top("order");
    // An aggregate call in the output columns, maybe inside another call (coalesce(sum(x), 0)).
    // A scalar subquery there has its own FROM and is not read.
    if (1..from).any(|i| word(&toks[i]) == "select") {
        return None;
    }
    // Only an ORDER BY says the LIMIT was meant to choose rows; without one, any LIMIT keeps
    // the one row there is.
    order?;
    let aggregate = (1..from).any(|i| {
        let w = word(&toks[i]);
        AGGREGATES.contains(&w.as_str())
            && toks.get(i + 1).is_some_and(|n| &sql[n.start..n.end] == "(")
            // min(a, b) and max(a, b), with two or more arguments, are scalar functions.
            && !(matches!(w.as_str(), "min" | "max") && {
                let inner = toks[i + 1].depth + 1;
                toks[i + 2..]
                    .iter()
                    .take_while(|t| t.depth >= inner)
                    .any(|t| t.depth == inner && &sql[t.start..t.end] == ",")
            })
    });
    if !aggregate {
        return None;
    }
    Some(AggregateLimit {
        rewrite: rewrite(sql, &toks, from, order, limit),
    })
}

/// `SELECT <list> FROM (SELECT * FROM <rest>) AS <alias>`: the alias the outer list uses.
fn rewrite(
    sql: &str,
    toks: &[Tok],
    from: usize,
    order: Option<usize>,
    limit: usize,
) -> Option<String> {
    let order = order?;
    let word = |t: &Tok| sql[t.start..t.end].to_ascii_lowercase();
    // The FROM clause runs to the next top-level clause keyword.
    let end = (from + 1..toks.len())
        .find(|&i| {
            toks[i].depth == 0 && matches!(word(&toks[i]).as_str(), "where" | "order" | "limit")
        })
        .unwrap_or(toks.len());
    let source: Vec<&Tok> = toks[from + 1..end].iter().collect();
    // One table, optionally aliased: `t`, `t x`, `t AS x`.
    let plain = |t: &Tok| {
        let w = &sql[t.start..t.end];
        w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !w.starts_with(|c: char| c.is_ascii_digit())
    };
    let alias = match source.as_slice() {
        [t] if plain(t) => word(t),
        [_, a] if plain(source[0]) && plain(a) => word(a),
        [_, k, a] if plain(source[0]) && word(k) == "as" && plain(a) => word(a),
        _ => return None,
    };
    // ORDER BY must name input columns: an output alias (`ORDER BY total`) or an aggregate
    // means something else, and the subquery couldn't see it.
    let outputs: Vec<String> = (1..from)
        .filter(|&i| toks[i].depth == 0 && word(&toks[i]) == "as")
        .filter_map(|i| toks.get(i + 1).map(word))
        .collect();
    if (order..limit).any(|i| {
        let w = word(&toks[i]);
        outputs.contains(&w) || AGGREGATES.contains(&w.as_str())
    }) {
        return None;
    }
    let list = sql[toks[0].end..toks[from].start].trim();
    let rest = sql[toks[from].end..].trim();
    Some(format!(
        "SELECT {list} FROM (SELECT * FROM {rest}) AS {alias}"
    ))
}

/// A Unix-seconds column (`at`, `occurred_at`, any `*_at`, `block_time`): what the history's
/// time columns are called.
fn time_column(w: &str) -> bool {
    let w = w.to_ascii_lowercase();
    w == "at" || w.ends_with("_at") || w == "block_time"
}

/// The second mistake: a Unix-seconds column compared with text, as in
/// `at >= datetime('now', '-7 days')`, `occurred_at > '2026-11-01'` or
/// `at >= strftime('%s', 'now', '-1 day')`. SQLite orders every number before every string,
/// so such a comparison is always false (or always true) and the answer is silently 0 or
/// everything. Returns the query with the text side read as Unix seconds: `datetime(...)` as
/// `unixepoch(...)`, `date(...)` as `unixepoch(..., 'start of day')`, a date string `'d'` as
/// `unixepoch('d')` and `strftime('%s', ...)` cast to an integer. None: no such comparison.
pub fn text_time(sql: &str) -> Option<String> {
    let toks = tokens(sql)?;
    let text = |i: usize| &sql[toks[i].start..toks[i].end];
    let lower = |i: usize| text(i).to_ascii_lowercase();
    let is_op = |i: usize| matches!(text(i), "<" | ">" | "=" | "!");
    // The token index of the `)` closing the `(` at `open`.
    let close = |open: usize| {
        let d = toks[open].depth;
        (open + 1..toks.len()).find(|&j| text(j) == ")" && toks[j].depth == d)
    };
    let opening = |shut: usize| {
        let d = toks[shut].depth;
        (0..shut)
            .rev()
            .find(|&j| text(j) == "(" && toks[j].depth == d)
    };
    // (byte range to replace, replacement)
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    // The text operand starting at token `i`, as an edit.
    let operand = |i: usize, edits: &mut Vec<(usize, usize, String)>| {
        if i >= toks.len() {
            return;
        }
        let w = lower(i);
        let call = toks.get(i + 1).is_some_and(|_| text(i + 1) == "(");
        let date_literal = |s: &str| {
            let b = s.as_bytes();
            s.len() >= 12 && b[0] == b'\'' && b[1..5].iter().all(u8::is_ascii_digit) && b[5] == b'-'
        };
        if call && w == "datetime" {
            edits.push((toks[i].start, toks[i].end, "unixepoch".into()));
        } else if call && w == "date" {
            if let Some(c) = close(i + 1) {
                edits.push((toks[i].start, toks[i].end, "unixepoch".into()));
                edits.push((toks[c].start, toks[c].start, ", 'start of day'".into()));
            }
        } else if call && w == "strftime" && toks.get(i + 2).is_some_and(|_| text(i + 2) == "'%s'")
        {
            if let Some(c) = close(i + 1) {
                edits.push((toks[i].start, toks[i].start, "CAST(".into()));
                edits.push((toks[c].end, toks[c].end, " AS INTEGER)".into()));
            }
        } else if date_literal(text(i)) {
            edits.push((toks[i].start, toks[i].start, "unixepoch(".into()));
            edits.push((toks[i].end, toks[i].end, ")".into()));
        }
    };
    for i in 0..toks.len() {
        // A column inside a call (`datetime(at, 'unixepoch')`) has `(` or `,` around it, not
        // an operator, so it is never matched below.
        if !time_column(text(i)) || !text(i).starts_with(|c: char| c.is_ascii_alphabetic()) {
            continue;
        }
        // column <op> text
        let mut j = i + 1;
        while j < toks.len() && is_op(j) && j - i <= 2 {
            j += 1;
        }
        if j > i + 1 {
            operand(j, &mut edits);
        } else if toks.get(i + 1).is_some() && lower(i + 1) == "between" {
            operand(i + 2, &mut edits);
            // The AND that closes the BETWEEN, at the same depth.
            if let Some(a) =
                (i + 3..toks.len()).find(|&k| toks[k].depth == toks[i].depth && lower(k) == "and")
            {
                operand(a + 1, &mut edits);
            }
        }
        // text <op> column
        let mut k = i;
        while k > 0 && is_op(k - 1) && i - k < 2 {
            k -= 1;
        }
        if k < i && k > 0 {
            let before = k - 1;
            if text(before) == ")" {
                if let Some(o) = opening(before).filter(|&o| o > 0) {
                    operand(o - 1, &mut edits);
                }
            } else {
                operand(before, &mut edits);
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    edits.sort_by_key(|e| (e.0, e.1));
    edits.dedup();
    let mut out = String::with_capacity(sql.len() + 32);
    let mut at = 0;
    for (s, e, r) in edits {
        if s < at {
            continue;
        }
        out.push_str(&sql[at..s]);
        out.push_str(&r);
        at = e;
    }
    out.push_str(&sql[at..]);
    Some(out)
}

/// `sql` with both mistakes fixed where the fix is known: the time comparison read as Unix
/// seconds ([`text_time`]), then the limited rows chosen in a subquery ([`aggregate_limit`]).
/// What the wallet sends in place of the model's SQL, so the engine answers the question the
/// model meant; a query it can't rewrite goes as it is, for the engine to refuse.
pub fn repair(sql: &str) -> String {
    let sql = text_time(sql).unwrap_or_else(|| sql.to_string());
    (aggregate_limit(&sql).and_then(|a| a.rewrite)).unwrap_or(sql)
}

/// The engine's refusal for [`text_time`].
pub fn text_time_message(rewrite: &str) -> String {
    format!(
        "a Unix-seconds time column (at, occurred_at, block_time, ...) is compared with text (datetime(), date(), a date string or strftime), which SQLite orders after every number, so the comparison is always false or always true. Compare with unixepoch(...), e.g. at >= unixepoch('now', '-7 days'); here: {rewrite}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // regression: D154
    #[test]
    fn repair_fixes_both_mistakes_and_leaves_a_good_query_alone() {
        let q = "SELECT count(*) FROM all_transfers WHERE at >= datetime('now', '-7 days') ORDER BY at DESC LIMIT 3";
        let r = repair(q);
        assert!(
            aggregate_limit(&r).is_none() && text_time(&r).is_none(),
            "{r}"
        );
        assert!(r.contains("LIMIT 3) AS all_transfers"), "{r}");
        let ok = "SELECT sum(amount_gwei) FROM all_transfers WHERE direction = 'out'";
        assert_eq!(repair(ok), ok);
    }

    // regression: D148
    #[test]
    fn a_time_column_compared_with_text_is_read_as_unix_seconds() {
        for (q, want) in [
            (
                "SELECT sum(amount_gwei) FROM all_transfers WHERE at >= datetime('now', '-24 hours')",
                "SELECT sum(amount_gwei) FROM all_transfers WHERE at >= unixepoch('now', '-24 hours')",
            ),
            (
                "SELECT count(*) FROM all_transfers WHERE at >= datetime(unixepoch('now','-7 days'), 'unixepoch') AND status = 'sent'",
                "SELECT count(*) FROM all_transfers WHERE at >= unixepoch(unixepoch('now','-7 days'), 'unixepoch') AND status = 'sent'",
            ),
            (
                "SELECT * FROM transactions t WHERE t.occurred_at > '2026-11-01'",
                "SELECT * FROM transactions t WHERE t.occurred_at > unixepoch('2026-11-01')",
            ),
            (
                "SELECT * FROM all_transfers WHERE at >= date('now')",
                "SELECT * FROM all_transfers WHERE at >= unixepoch('now', 'start of day')",
            ),
            (
                "SELECT * FROM all_transfers WHERE at >= strftime('%s', 'now', '-1 day')",
                "SELECT * FROM all_transfers WHERE at >= CAST(strftime('%s', 'now', '-1 day') AS INTEGER)",
            ),
            (
                "SELECT * FROM all_transfers WHERE at BETWEEN '2026-11-01' AND '2026-11-30 23:59'",
                "SELECT * FROM all_transfers WHERE at BETWEEN unixepoch('2026-11-01') AND unixepoch('2026-11-30 23:59')",
            ),
            (
                "SELECT * FROM all_transfers WHERE datetime('now','-7 days') <= at",
                "SELECT * FROM all_transfers WHERE unixepoch('now','-7 days') <= at",
            ),
        ] {
            assert_eq!(text_time(q).as_deref(), Some(want), "{q}");
        }
    }

    #[test]
    fn right_time_comparisons_are_left_alone() {
        for q in [
            "SELECT * FROM all_transfers WHERE at >= unixepoch('now', '-7 days')",
            "SELECT * FROM all_transfers WHERE datetime(at, 'unixepoch') >= '2026-11-01'",
            "SELECT * FROM all_transfers WHERE date(at, 'unixepoch') = date('now')",
            "SELECT * FROM all_transfers WHERE strftime('%Y-%m', at, 'unixepoch') = '2026-11'",
            "SELECT * FROM all_transfers WHERE at > 1794000000",
            "SELECT 'at >= datetime(x)' FROM all_transfers",
        ] {
            assert_eq!(text_time(q), None, "{q}");
        }
    }

    // regression: D148
    #[test]
    fn the_last_n_sum_is_found_and_rewritten() {
        let q = "SELECT coalesce(sum(amount_gwei), 0) AS spent_gwei FROM all_transfers WHERE direction = 'out' AND asset = 'ETH' AND status IN ('sent', 'confirmed') ORDER BY at DESC LIMIT 2";
        let f = aggregate_limit(q).unwrap();
        assert_eq!(
            f.rewrite.as_deref(),
            Some(
                "SELECT coalesce(sum(amount_gwei), 0) AS spent_gwei FROM (SELECT * FROM all_transfers WHERE direction = 'out' AND asset = 'ETH' AND status IN ('sent', 'confirmed') ORDER BY at DESC LIMIT 2) AS all_transfers"
            )
        );
        // An alias is kept for the outer list; a trailing semicolon is fine.
        let f = aggregate_limit(
            "select SUM(t.amount_gwei) from transactions t order by t.occurred_at desc limit 3;",
        )
        .unwrap();
        assert_eq!(
            f.rewrite.as_deref(),
            Some(
                "SELECT SUM(t.amount_gwei) FROM (SELECT * FROM transactions t order by t.occurred_at desc limit 3) AS t"
            )
        );
        let f =
            aggregate_limit("SELECT count(*) FROM all_transfers AS a ORDER BY a.at DESC LIMIT 5")
                .unwrap();
        assert!(f.rewrite.unwrap().ends_with(") AS a"));
    }

    // regression: D151
    #[test]
    fn correct_queries_are_left_alone() {
        for q in [
            // No ORDER BY: any LIMIT keeps the one row there is.
            "SELECT count(*) FROM all_transfers LIMIT 10",
            // Two-argument max is scalar.
            "SELECT max(amount_gwei, 0) FROM all_transfers ORDER BY at DESC LIMIT 5",
            "SELECT min(coalesce(amount_gwei, 0), 5) FROM all_transfers ORDER BY at LIMIT 2",
            // Already a subquery.
            "SELECT sum(amount_gwei) FROM (SELECT amount_gwei FROM all_transfers ORDER BY at DESC LIMIT 2)",
            // Grouped: LIMIT picks groups, as meant.
            "SELECT counterparty_name, sum(amount_gwei) AS s FROM all_transfers GROUP BY 1 ORDER BY s DESC LIMIT 1",
            // No aggregate.
            "SELECT amount_gwei FROM all_transfers ORDER BY at DESC LIMIT 1",
            // LIMIT 1 on the one row an aggregate gives.
            "SELECT sum(amount_gwei) FROM all_transfers WHERE direction = 'out' LIMIT 1",
            // Words in strings and comments don't count.
            "SELECT 'sum(x) limit 2' FROM all_transfers -- order by at limit 2",
            "SELECT max(at) FROM all_transfers",
            // Window functions and CTEs aren't read.
            "SELECT sum(amount_gwei) OVER (ORDER BY at) FROM all_transfers ORDER BY at LIMIT 2",
            "WITH x AS (SELECT * FROM all_transfers) SELECT sum(amount_gwei) FROM x ORDER BY at LIMIT 2",
        ] {
            assert_eq!(aggregate_limit(q), None, "{q}");
        }
    }

    #[test]
    fn joins_and_output_aliases_are_found_but_not_rewritten() {
        let f = aggregate_limit(
            "SELECT sum(t.amount_gwei) FROM transactions t JOIN transaction_tags g ON g.tx_id = t.tx_id ORDER BY t.occurred_at DESC LIMIT 2",
        )
        .unwrap();
        assert_eq!(f.rewrite, None);
        let f =
            aggregate_limit("SELECT sum(amount_gwei) AS s FROM all_transfers ORDER BY s LIMIT 2")
                .unwrap();
        assert_eq!(f.rewrite, None);
    }

    #[test]
    fn unbalanced_input_is_not_read() {
        assert_eq!(
            aggregate_limit("SELECT sum(x FROM t ORDER BY a LIMIT 2"),
            None
        );
        assert_eq!(aggregate_limit("SELECT 'open FROM t"), None);
    }

    /// SQL-shaped input from the words and symbols the checks read, so the shapes they
    /// rewrite come up often; plus any text at all.
    fn sqlish() -> impl proptest::strategy::Strategy<Value = String> {
        use proptest::prelude::*;
        let word = prop::sample::select(vec![
            "SELECT",
            "sum(amount_gwei)",
            "count(*)",
            "max(at, 1)",
            "coalesce(",
            ")",
            "(",
            ",",
            "*",
            "FROM",
            "all_transfers",
            "t",
            "AS",
            "s",
            "WHERE",
            "at",
            "occurred_at",
            "block_time",
            ">=",
            "<",
            "=",
            "BETWEEN",
            "AND",
            "datetime('now', '-7 days')",
            "date('now')",
            "strftime('%s', 'now')",
            "'2026-11-01'",
            "unixepoch('now')",
            "ORDER",
            "BY",
            "DESC",
            "LIMIT",
            "2",
            "GROUP",
            "JOIN",
            "WITH",
            "OVER",
            "'it''s'",
            "\"at\"",
            "-- c\n",
            "/* c */",
            ";",
            "é",
        ]);
        prop_oneof![
            prop::collection::vec(word, 0..24).prop_map(|w| w.join(" ")),
            any::<String>(),
        ]
    }

    proptest::proptest! {
        /// `repair` never panics; what it sends passes both of the engine's checks, unless
        /// it is an aggregate-and-LIMIT that has no known rewrite (the engine refuses that
        /// one); it is a fixed point; and a query that passes both checks goes unchanged.
        #[test]
        fn repair_is_safe_to_send_and_idempotent(sql in sqlish()) {
            let r = repair(&sql);
            proptest::prop_assert_eq!(text_time(&r), None, "{}", r);
            proptest::prop_assert!(aggregate_limit(&r).is_none_or(|a| a.rewrite.is_none()), "{}", r);
            proptest::prop_assert_eq!(&repair(&r), &r);
            if aggregate_limit(&sql).is_none() && text_time(&sql).is_none() {
                proptest::prop_assert_eq!(&r, &sql);
            }
        }
    }
}
