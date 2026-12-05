"""If/else on read handles (D50): placement, both branches planned, scoping, no document data."""
import pytest

from pipeline.interpreter.runtime import check
from pipeline.interpreter.values import ScriptError
from pipeline.tests.interpreter.test_runtime import INVOICE, run

pytestmark = pytest.mark.unit

IF_ELSE = '''if read_balance("savings") > 1:
    pay(payees=["rahul"], amounts=["0.5"])
else:
    pay(payees=["parth"], amounts=["0.01"])
status()
'''


def test_both_branches_are_planned_and_the_value_is_never_read():
    r = run(IF_ELSE)
    assert r["ok"], r
    paths = [(q["args"].get("payees", [{}])[0].get("v"), q["path"]) for q in r["requests"]]
    assert paths == [("rahul", [["c1", "then"]]), ("parth", [["c1", "else"]]), (None, [])]
    c = r["conds"]["c1"]
    assert (c["read"], c["args"]["wallet"]["v"], c["op"], c["value"]["v"]) == ("balance", "savings", ">", "1")


def test_literal_on_the_left_flips_the_operator_and_nests():
    r = run('if 0.3 <= weekly_left("parth"):\n    if insight_value("SELECT COUNT(*) FROM transactions") == 0:\n'
            '        pay(payees=["parth"], amounts=["0.3"])\nelif read_balance() < -1:\n    pass\n')
    assert r["ok"], r
    c1, c2, c3 = (r["conds"][k] for k in ("c1", "c2", "c3"))
    assert (c1["read"], c1["op"], c1["value"]["v"]) == ("weekly_left", ">=", "0.3")
    assert (c2["read"], c2["op"], c2["value"]["v"]) == ("sql", "==", "0")
    assert (c3["read"], c3["args"]["wallet"]["p"], c3["value"]["v"]) == ("balance", "config", "-1")
    assert r["requests"][0]["path"] == [["c1", "then"], ["c2", "then"]]


@pytest.mark.parametrize("script", [
    'x = read_balance("savings")',
    'pay(payees=["a"], amounts=[read_balance("savings")])',
    'if read_balance("savings"):\n    pass',
    'if not read_balance("savings") > 1:\n    pass',
    'if read_balance("savings") > 1 and True:\n    pass',
    'if read_balance("savings") > weekly_left("bob"):\n    pass',
    'if read_balance("savings") > x:\n    pass',
    'if read_balance("savings") in [1]:\n    pass',
    'x = [1 for a in [1] if read_balance("savings") > 1]',
    'if read_balance("savings") > True:\n    pass',
])
def test_handles_only_in_an_if_against_a_number(script):
    with pytest.raises(ScriptError) as e:
        check(script)
    assert e.value.code == "E_SCRIPT_REJECTED"


@pytest.mark.parametrize("script,why", [
    ('if read_balance("savings") > "1e3":\n    pass', "plain decimal"),
    ('if read_balance("savings") > "lots":\n    pass', "plain decimal"),
    ('if weekly_left() > 1:\n    pass', "one text argument"),
    ('if read_balance("Savings!") > 1:\n    pass', "read_balance()"),
    ('if insight_value("DELETE FROM transactions") > 1:\n    pass', "insight_value()"),
    ('if read_balance("savings", "daily") > 1:\n    pass', "one argument"),
])
def test_bad_conditions_stop_at_their_line(script, why):
    r = run(script)
    assert not r["ok"] and why in r["error"]["message"] and r["error"]["line"] == 1


def test_a_condition_cant_read_a_document_value():
    script = ('d = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\n'
              'if weekly_left(i.payee) > 1:\n    pass\n')
    r = run(script, INVOICE, records=[{"payee": "bob", "amount": "1"}])
    assert not r["ok"] and "document" in r["error"]["message"] and r["error"]["line"] == 3


def test_names_set_in_a_branch_end_with_it():
    r = run('if read_balance() > 1:\n    who = "rahul"\nelse:\n    who = "parth"\npay(payees=[who], amounts=["1"])')
    assert not r["ok"] and "before it is set" in r["error"]["message"]
    r = run('who = "rahul"\nif read_balance() > 1:\n    who = "parth"\npay(payees=[who], amounts=["1"])')
    assert r["ok"] and r["requests"][0]["args"]["payees"][0]["v"] == "rahul"


def test_requests_in_every_branch_count_toward_the_limit():
    body = "\n".join(f'    pay(payees=["p{i}"], amounts=["1"])' for i in range(5))
    r = run(f"if read_balance() > 1:\n{body}\nelse:\n{body}\n")
    assert not r["ok"] and "at most 8" in r["error"]["message"]
