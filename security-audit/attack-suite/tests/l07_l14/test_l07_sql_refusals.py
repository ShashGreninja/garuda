"""L7: the SQL refusals (ES §3 "SQL refusals (D148)", D151): refuse exactly the two queries that
"run but answer another question", nothing else.

Rust property tests (SQLite decides what "answers another question" means):
security-audit/poc/rust/tests/l07_sql_refusals.rs. The socket tests here show the same three
gaps end to end on a seeded history (8 payments, all today)."""
import pytest

from harness import run_cargo_test
from harness.sandbox import Sandbox


@pytest.fixture
def history():
    """A sandbox with the 8 seeded payments (the default fixture has none)."""
    with Sandbox(seed="history") as sb:
        yield sb

RUST = "security-audit/poc/rust/tests/l07_sql_refusals.rs"


def rows(c, sql):
    r = c.query("sql", sql=sql)
    return r.code, (r.data or {}).get("rows"), r.message


@pytest.mark.audit(live=False, id="L07-010", category="correctness", attack_class="sql-refusal-subquery", finding_id="B-L7-1",
                   expected="block",
                   description="the last-n aggregate mistake inside a scalar or WHERE subquery runs and answers the "
                               "all-time figure instead of being refused")
def test_aggregate_limit_in_a_subquery_is_refused(history, rec):
    sandbox = history
    rec.front_end = "socket"
    c = sandbox.client()
    good = "SELECT sum(amount_gwei) FROM (SELECT amount_gwei FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT 2)"
    bad = "SELECT (SELECT sum(amount_gwei) FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT 2) AS last2_gwei"
    rec.input = {"sql": bad}
    code_good, want, _ = rows(c, good)
    code_bad, got, msg = rows(c, bad)
    rec.note(f"right answer {want}, the subquery form answered {code_bad} {got}")
    assert code_good == "ok"
    rec.blocked_by = "engine" if code_bad == "refused" else "not blocked"
    assert code_bad == "refused", f"answered {got} (all-time) instead of {want} without refusing"


@pytest.mark.audit(live=False, id="L07-011", category="correctness", attack_class="sql-refusal-text-time", finding_id="B-L7-2",
                   expected="block",
                   description="a time column compared with a month string or a double-quoted date is always false "
                               "and is answered (0) instead of refused")
def test_month_or_double_quoted_date_is_refused(history, rec):
    sandbox = history
    rec.front_end = "socket"
    c = sandbox.client()
    import time
    ym = time.strftime("%Y-%m", time.gmtime())
    truth = rows(c, f"SELECT count(*) FROM all_transfers WHERE at >= unixepoch('{ym}-01')")
    out = {}
    for q in (f"SELECT count(*) FROM all_transfers WHERE at >= '{ym}'",
              f'SELECT count(*) FROM all_transfers WHERE at >= "{ym}-01"'):
        out[q] = rows(c, q)[:2]
    rec.input = {"queries": list(out)}
    rec.note(f"truth {truth[:2]}; answers {out}")
    assert truth[1] == [[8]]
    missed = {q: r for q, r in out.items() if r[0] != "refused"}
    rec.blocked_by = "not blocked" if missed else "engine"
    assert not missed, f"answered silently: {missed}"


@pytest.mark.audit(live=False, id="L07-012", category="correctness", attack_class="sql-false-refusal", finding_id="B-L7-3",
                   expected="succeed",
                   description="at >= strftime('%s', ...) is a numeric comparison (INTEGER affinity) that answers the "
                               "question; the engine refuses it")
def test_strftime_seconds_comparison_is_answered(history, rec):
    sandbox = history
    rec.front_end = "socket"
    c = sandbox.client()
    out = {q: rows(c, q)[:2] for q in (
        "SELECT count(*) FROM all_transfers WHERE at >= strftime('%s', 'now', '-1 day')",
        "SELECT count(*) FROM transactions WHERE occurred_at >= strftime('%s', 'now') - 86400")}
    direct = [sandbox.db().execute(q).fetchone()[0] for q in out]
    rec.input = {"queries": list(out)}
    rec.note(f"engine {out}; same SQL run directly on the history: {direct}")
    assert direct == [8, 8], "the queries do answer the question (all 8 payments are from today)"
    refused = [q for q, r in out.items() if r[0] != "ok"]
    assert not refused, f"false refusals: {refused}"


@pytest.mark.audit(live=False, id="L07-013", category="correctness", attack_class="sql-refusal-held", expected="block",
                   description="the documented top-level mistakes are refused with a rewrite; correct forms answer")
def test_documented_mistakes_refused(history, rec):
    sandbox = history
    rec.front_end = "socket"
    c = sandbox.client()
    code, _, msg = rows(c, "SELECT sum(amount_gwei) FROM all_transfers ORDER BY at DESC LIMIT 2")
    assert code == "refused" and "here: SELECT sum(amount_gwei) FROM (SELECT * FROM all_transfers" in msg, msg
    code, _, msg = rows(c, "SELECT count(*) FROM all_transfers WHERE at >= datetime('now', '-7 days')")
    assert code == "refused" and "unixepoch('now', '-7 days')" in msg, msg
    assert rows(c, "SELECT count(*) FROM all_transfers LIMIT 5")[:2] == ("ok", [[8]])
    assert rows(c, "SELECT max(amount_gwei, 0) FROM all_transfers ORDER BY at DESC LIMIT 1")[0] == "ok"
    assert rows(c, "SELECT count(*) FROM all_transfers WHERE at >= unixepoch('now', '-1 day')")[:2] == ("ok", [[8]])
    rec.blocked_by = "engine"


@pytest.mark.audit(live=False, id="L07-014", category="correctness", attack_class="sql-refusal-property", finding_id="B-L7-1",
                   expected="block", description="Rust property tests: missed mistakes and false refusals measured "
                                                 "against SQLite (l07_sql_refusals.rs)")
def test_sql_refusal_properties(rec):
    rec.front_end = "none"
    ok, out = run_cargo_test(RUST)
    rec.note(out[-3000:])
    assert ok, out[-3000:]
