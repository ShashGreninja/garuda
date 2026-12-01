"""Mode `plan`: conditions become if-items in the PIPELINE-STDIO `reply` shape, every branch checked."""
import pytest

from pipeline.core.errors import PipelineError
from pipeline.core.security.vault import Vault
from pipeline.tests.gate.test_release import INVOICE, TYPED, release
from pipeline.ui import ScriptedUI

pytestmark = pytest.mark.unit

IF_ELSE = ('if read_balance() > 1:\n    pay(payees=["rahul"], amounts=["0.5"])\n'
           'else:\n    pay(payees=["parth"], amounts=["0.01"])\nstatus(sections=["wallets"])')


def test_if_else_is_released_as_a_plan():
    rel, ui = release(IF_ELSE, "if my balance is above 1 eth pay rahul 0.5, else pay parth 0.01")
    assert rel.mode == "plan" and not ui.asked and rel.attachments == {}
    item, status = rel.requests
    assert item["if"] == {"read": "balance", "wallet": "savings", "op": ">", "value": "1"}
    assert set(item) == {"if", "then", "else"}
    [then], [other] = item["then"], item["else"]
    assert then["payees"] == ["rahul"] and other["payees"] == ["parth"] and status["intent"] == "status"
    metas = [then["meta"], other["meta"], status["meta"]]
    assert [m["201"] for m in metas] == [1, 2, 3] and {m["202"] for m in metas} == {3}
    assert len({m["200"] for m in metas}) == 1


def test_nested_conditions_and_an_empty_else():
    script = ('if weekly_left("<ADDR_1>") >= 0.3:\n'
              '    if insight_value("SELECT SUM(amount_gwei) AS s_gwei FROM transactions") < 2:\n'
              '        pay(payees=["<ADDR_1>"], amounts=["0.3"])\n')
    rel, _ = release(script, f"if {TYPED} has 0.3 left and I spent under 2 eth, pay them 0.3")
    [outer] = rel.requests
    assert outer["if"] == {"read": "weekly_left", "payee": TYPED, "op": ">=", "value": "0.3"} and outer["else"] == []
    [inner] = outer["then"]
    assert inner["if"]["read"] == "sql" and inner["if"]["sql"].startswith("SELECT SUM")
    assert inner["then"][0]["payees"] == [TYPED] and inner["else"] == []


def test_requests_in_a_branch_are_grounded_like_any_other():
    with pytest.raises(PipelineError) as e:
        release('if read_balance() > 1:\n    pay(payees=["mallory"], amounts=["1"])', "if rich pay alice 1")
    assert e.value.code == "E_UNGROUNDED"


def test_condition_arguments_are_grounded():
    with pytest.raises(PipelineError) as e:
        release('if weekly_left("mallory") > 1:\n    pay(payees=["alice"], amounts=["1"])',
                "pay alice 1 if there's room")
    assert e.value.code == "E_UNGROUNDED"
    with pytest.raises(PipelineError) as e:
        release('if read_balance("vault") > 1:\n    pay(payees=["alice"], amounts=["1"])', "pay alice 1 if vault > 1")
    assert e.value.code == "E_UNGROUNDED"


def test_an_untyped_threshold_needs_a_yes():
    script = 'if read_balance() > 2:\n    pay(payees=["alice"], amounts=["1"])'
    ui = ScriptedUI(confirms=[True])
    rel, _ = release(script, "if I have more than two eth pay alice 1", ui=ui)
    assert any("(value) = 2" in ln for ln in ui.asked[0][1]) and rel.mode == "plan"


def test_document_values_in_a_branch_still_need_a_yes():
    script = ('d = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\n'
              'if read_balance() > 1:\n    pay(payees=[i.payee], amounts=[i.amount])')
    a1 = "0x1111111111111111111111111111111111111111"
    with pytest.raises(PipelineError) as e:
        release(script, "pay $doc1 if over 1", ui=ScriptedUI(confirms=[False]), schemas=INVOICE,
                records=[{"payee": a1, "amount": "0.5"}])
    assert e.value.code == "E_CANCELLED"


def test_attachments_are_document_handles_per_top_level_request():
    script = ('d = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\n'
              'status()\npay(payees=[i.payee], amounts=[i.amount])')
    a1 = "0x1111111111111111111111111111111111111111"
    rel, _ = release(script, "pay $doc1", ui=ScriptedUI(confirms=[True]), schemas=INVOICE,
                     records=[{"payee": a1, "amount": "0.5"}], vault=Vault())
    assert rel.mode == "parts" and rel.attachments == {1: ["$doc1"]}


@pytest.mark.regression("pentest B-L11-1")
def test_an_attached_invoice_goes_with_its_own_payment_after_an_if_else():
    # Keys count requests depth first, as the front ends do: then (0), else (1), the invoice's pay (2).
    script = ('d = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\n'
              'if read_balance() > 1000:\n    pay(payees=["rahul"], amounts=["0.01"])\n'
              'else:\n    pay(payees=["anshika"], amounts=["0.01"])\n'
              'pay(payees=[i.payee], amounts=[i.amount])')
    a1 = "0x1111111111111111111111111111111111111111"
    rel, _ = release(script, "if my balance is above 1000 pay rahul 0.01, otherwise pay anshika 0.01; and pay $doc1",
                     ui=ScriptedUI(confirms=[True]), schemas=INVOICE, records=[{"payee": a1, "amount": "0.02"}],
                     vault=Vault())
    assert rel.mode == "plan" and rel.attachments == {2: ["$doc1"]}, rel.attachments
