"""The interpreter: the allowed language, provenance, per-call validation, limits."""
import pytest

from pipeline.core.errors import PipelineError
from pipeline.interpreter.job import run_job
from pipeline.interpreter.runtime import Deps, check
from pipeline.interpreter.values import DocRef, ScriptError

pytestmark = pytest.mark.unit

INVOICE = {"invoice": {"description": "the payment", "many": False,
                       "fields": {"payee": {"type": "address"}, "amount": {"type": "eth_amount"}}}}
ROWS = {"rows": {"many": True, "fields": {"payee": {"type": "address"}, "amount": {"type": "eth_amount"}}}}
A1 = "0x1111111111111111111111111111111111111111"
A2 = "0x2222222222222222222222222222222222222222"


def deps(records=None, default="savings"):
    doc = DocRef("$doc1", "inv.txt", "text", tainted=True, taint_reasons=("plain-text",), sha256="ab")

    def parse(h):
        if h != "$doc1":
            raise PipelineError("E_DOCUMENT_UNKNOWN", handle=h)
        return doc

    return lambda job: Deps(parse_document=parse, extract=lambda d, s: list(records or []),
                            default_payer=default, wallets=("savings", "daily"))


def run(script, schemas=None, records=None, default="savings"):
    return run_job({"script": script, "schemas": schemas}, deps(records, default))


@pytest.mark.parametrize("script", [
    "import os", "__import__('os')", "open('x')", "exec('1')", "eval('1')", "x = lambda: 1",
    "while True: pass", "def f(): pass", "class A: pass", "x = (1).__class__", "x = 'a'.upper()",
    "x = f'{1}'", "x = 1 + 1", "pay(**{'payees': []})", "with open('x') as f: pass",
    "try:\n    pass\nexcept Exception:\n    pass", "x, y = 1, 2", "pay = 1", "_x = 1", "x = [1][0:1]",
    "global x", "del x", "x = {1: 2}",
])
def test_rejected_constructs(script):
    with pytest.raises(ScriptError) as e:
        check(script)
    assert e.value.code == "E_SCRIPT_REJECTED"


def test_long_script_rejected():
    with pytest.raises(ScriptError):
        check("x = 1\n" * 2000)


def test_simple_pay_fills_default_payer_and_amount_text():
    r = run('pay(payees=["alice"], amounts=[0.01])')
    assert r["ok"], r
    [req] = r["requests"]
    assert req["intent"] == "pay"
    assert req["args"]["payer"] == {"v": "savings", "p": "config", "s": "your default wallet", "t": False}
    assert req["args"]["amounts"][0]["v"] == "0.01" and req["args"]["amounts"][0]["p"] == "literal"


def test_no_default_and_several_wallets_is_rejected():
    r = run('pay(payees=["alice"], amounts=["1"])', default=None)
    assert not r["ok"] and r["error"]["code"] == "E_PLAN_REJECTED"


def test_bad_shape_stops_at_its_line():
    r = run('status()\npay(payees=["alice", "bob"], amounts=["1"])')
    assert not r["ok"] and r["error"]["code"] == "E_SCRIPT_FAILED" and r["error"]["line"] == 2


def test_unknown_argument_rejected():
    r = run('pay(payees=["alice"], amounts=["1"], memo="hi")')
    assert not r["ok"] and "memo" in r["error"]["message"]


def test_document_values_are_untrusted_and_tagged_with_their_doc():
    r = run('d = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\npay(payees=[i.payee], amounts=[i.amount])',
            INVOICE, [{"payee": A1, "amount": "0.5"}])
    assert r["ok"], r
    [req] = r["requests"]
    leaf = req["args"]["payees"][0]
    assert leaf["p"] == "untrusted" and leaf["t"] is True and leaf["s"] == "inv.txt"
    assert req["docs"] == ["$doc1"]
    assert r["docs"]["$doc1"]["sha256"] == "ab"


def test_several_records_become_one_pick_group():
    r = run('d = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\npay(payees=[i.payee], amounts=[i.amount])',
            INVOICE, [{"payee": A1, "amount": "0.5"}, {"payee": A2, "amount": "0.7"}])
    assert r["ok"], r
    args = r["requests"][0]["args"]
    assert args["payees"][0]["pick"] == args["amounts"][0]["pick"] == "g1"
    assert len(r["groups"]["g1"]["candidates"]) == 2


def test_many_records_in_a_comprehension():
    r = run('d = parse_document("$doc1")\nrows = qllm_extract(d, "rows")\n'
            'pay(payees=[x.payee for x in rows], amounts=[x.amount for x in rows])',
            ROWS, [{"payee": A1, "amount": "0.5"}, {"payee": A2, "amount": "0.7"}])
    assert r["ok"], r
    assert [p["v"] for p in r["requests"][0]["args"]["payees"]] == [A1, A2]


def test_branching_on_document_content_is_refused():
    r = run('d = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\n'
            'if i.amount == "0.5":\n    pay(payees=["alice"], amounts=["1"])', INVOICE, [{"payee": A1, "amount": "0.5"}])
    assert not r["ok"] and "branch" in r["error"]["message"]


def test_filtering_on_document_content_is_refused():
    r = run('d = parse_document("$doc1")\nrows = qllm_extract(d, "rows")\n'
            'pay(payees=[x.payee for x in rows if x.amount == "0.5"], amounts=["1"])', ROWS,
            [{"payee": A1, "amount": "0.5"}])
    assert not r["ok"]


TWO = [{"payee": A1, "amount": "0.5"}, {"payee": A2, "amount": "0.7"}]
ROWS_OF = 'rows = qllm_extract(parse_document("$doc1"), "rows")\n'


@pytest.mark.regression("pipeline D118", "DR-INT-1")
@pytest.mark.parametrize("test", ["len(rows) > 1", "rows", "not rows", "rows and True", "len(rows) == 0"])
def test_branching_on_how_many_records_a_document_has_is_refused(test):
    # The document's record count chose between two requests the program wrote, with both
    # coming out as plain literals: len() relabelled the count as trusted and `if rows:` tested it.
    for records in (TWO, []):
        r = run(ROWS_OF + f'if {test}:\n    pay(payees=["alice"], amounts=["5"])\n'
                'else:\n    pay(payees=["bob"], amounts=["0.01"])', ROWS, records)
        assert not r["ok"] and "branch" in r["error"]["message"], (test, records, r)


@pytest.mark.regression("pipeline D118", "DR-INT-1")
def test_a_record_count_is_a_document_value():
    r = run(ROWS_OF + 'pay(payees=["alice"], amounts=[len(rows)])', ROWS, TWO)
    assert r["ok"], r
    [amount] = r["requests"][0]["args"]["amounts"]
    assert (amount["v"], amount["p"], amount["s"], amount["t"]) == ("2", "untrusted", "inv.txt", True)
    ok = run('xs = ["a", "b"]\npay(payees=["alice"], amounts=[len(xs)])')
    assert ok["requests"][0]["args"]["amounts"][0]["p"] == "literal"    # the program's own list stays trusted


@pytest.mark.regression("pipeline D118", "DR-INT-1")
@pytest.mark.parametrize("body", ['pay(payees=["alice"], amounts=["5"])', "status()",
                                  'pay(payees=[r.payee], amounts=[r.amount])'])
def test_no_request_is_made_once_per_record(body):
    r = run(ROWS_OF + f"for r in rows:\n    {body}", ROWS, TWO)
    assert not r["ok"] and "once per record" in r["error"]["message"], r
    assert "make one call with lists" in r["error"]["message"]


@pytest.mark.regression("pipeline D118", "DR-INT-1")
def test_what_a_loop_over_records_sets_is_the_documents_even_when_it_never_runs():
    script = 'x = "bob"\n' + ROWS_OF + 'for r in rows:\n    x = "alice"\npay(payees=[x], amounts=["1"])'
    for records, who in ((TWO, "alice"), ([], "bob")):
        r = run(script, ROWS, records)
        assert r["ok"], r
        [payee] = r["requests"][0]["args"]["payees"]
        assert (payee["v"], payee["p"], payee["s"]) == (who, "untrusted", "inv.txt"), records


@pytest.mark.regression("pipeline D118", "DR-INT-1")
def test_one_element_per_record_is_a_document_value():
    r = run(ROWS_OF + 'pay(payees=[r.payee for r in rows], amounts=["1" for r in rows])', ROWS, TWO)
    assert r["ok"], r
    amounts = r["requests"][0]["args"]["amounts"]
    assert [(a["v"], a["p"]) for a in amounts] == [("1", "untrusted"), ("1", "untrusted")]


def test_document_and_record_cant_be_arguments():
    r = run('d = parse_document("$doc1")\nstatus(sections=[d])')
    assert not r["ok"] and "document" in r["error"]["message"]


def test_fetch_web_takes_a_handle_never_an_address():
    r = run('w = fetch_web("https://example.com")')
    assert not r["ok"] and "never an address" in r["error"]["message"]


def test_parse_document_refuses_a_web_handle():
    r = run('w = parse_document("$web1")')
    assert not r["ok"] and "fetch_web" in r["error"]["message"]


def test_unknown_document_and_schema():
    assert run('parse_document("$doc9")')["error"]["code"] == "E_DOCUMENT_UNKNOWN"
    r = run('d = parse_document("$doc1")\nqllm_extract(d, "nope")')
    assert not r["ok"] and "no schema" in r["error"]["message"]


def test_bad_schema_spec_is_rejected():
    r = run("status()", {"x": {"fields": {"a": {"type": "code"}}}})
    assert not r["ok"] and r["error"]["code"] == "E_SCRIPT_REJECTED"


def test_request_limit():
    r = run("\n".join(["status()"] * 9))
    assert not r["ok"] and "at most 8" in r["error"]["message"]


def test_loop_limit_and_steps():
    r = run("xs = [" + ",".join(["1"] * 101) + "]\nfor x in xs:\n    pass")
    assert not r["ok"]


def test_variables_loops_and_conditions_on_trusted_values():
    r = run('names = ["alice", "bob"]\nfor n in names:\n    if n != "bob":\n        status(payees=[n])\n'
            'today_is = today()\nhistory(until=today_is)')
    assert r["ok"], r
    assert [q["intent"] for q in r["requests"]] == ["status", "history"]
    assert r["requests"][1]["args"]["until"]["p"] == "tool"


def test_crash_is_contained():
    def boom(job):
        raise RuntimeError("secret text from a bug")
    r = run_job({"script": "status()"}, boom)
    assert not r["ok"] and "secret text" not in str(r)


def test_double_escaped_script_is_repaired_but_still_checked():
    from pipeline.pllm.planner import unescape_script
    bad = 'doc = parse_document(\\"$doc1\\")\\nstatus()'
    fixed = unescape_script(bad)
    assert fixed == 'doc = parse_document("$doc1")\nstatus()'
    assert unescape_script('status()') == 'status()'
    assert unescape_script('import os\\nx = 1') == 'import os\nx = 1'   # unescaped, then check() refuses it
    with pytest.raises(ScriptError):
        check(unescape_script('import os\\nx = 1'))


def test_document_values_carry_their_lines_and_reliability():
    from pipeline.qllm.extractor import Row
    doc = DocRef("$doc1", "inv.pdf", "x", lines=({"line": 3, "tag": "ocr_only", "text": A1},
                                                 {"line": 4, "tag": "verified", "text": "0.5 ETH"}))
    r = run_job({"script": 'd = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\n'
                           'pay(payees=[i.payee], amounts=[i.amount])', "schemas": INVOICE},
                lambda j: Deps(parse_document=lambda h: doc,
                               extract=lambda d, s: [Row({"payee": A1, "amount": "0.5"}, {"payee": (3,), "amount": (4,)})],
                               default_payer="savings"))
    args = r["requests"][0]["args"]
    assert args["payees"][0]["l"] == [3] and args["payees"][0]["r"] == "unreliable_unverified"
    assert args["amounts"][0]["l"] == [4] and args["amounts"][0]["r"] == "verified"
