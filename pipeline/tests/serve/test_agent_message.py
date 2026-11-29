"""The `agent` message (pipeline D71): an external agent's script with the user's own words, run
like a turn without the P-LLM: the interpreter, the gate in its normal mode, one `reply`."""
import pytest

from pipeline.tests.fixtures.fake_wallet import FakeWallet
from pipeline.tests.helpers import ScriptedGateway, program
from pipeline.tests.serve.test_serve import hello, run, turn

ADDR = "0x52908400098527886E0F7030069857D2E4169EE7"


def agent(script, user_text, id_="w2"):
    return {"type": "agent", "id": id_, "script": script, "user_text": user_text}


def test_a_grounded_script_is_released_without_the_pllm_or_a_question():
    w = FakeWallet().send(hello()).send(agent('pay(payees=["alice"], amounts=["0.01"])', "send 0.01 eth to alice"))
    g, _ = run(w)
    [reply] = w.of("reply", re="w2")
    r = reply["reply"]
    assert r["intent"] == "pay" and r["payees"] == ["alice"] and r["amounts"] == ["0.01"]
    assert r["meta"]["102"] == "agent" and r["meta"]["101"] == "mcp:external-agent"
    assert r["meta"]["105"] == "send 0.01 eth to alice"
    assert not w.of("ui", kind="confirm")                      # everything was in the user's words
    # No P-LLM answer was scripted, so a reply at all proves the P-LLM was never asked.


def test_a_value_not_in_the_users_words_gets_the_one_usual_check():
    w = FakeWallet(confirms=[True]).send(hello()).send(
        agent('pay(payees=["alice"], amounts=["0.5"])', "send 0.01 eth to alice"))
    run(w)
    [ask] = w.of("ui", kind="confirm")
    assert any("0.5" in line for line in ask["lines"])
    assert w.of("reply", re="w2")


def test_no_at_the_check_cancels():
    w = FakeWallet(confirms=[False]).send(hello()).send(
        agent('pay(payees=["alice"], amounts=["0.5"])', "send 0.01 eth to alice"))
    run(w)
    [err] = w.of("error", re="w2")
    assert err["code"] == "E_CANCELLED" and not w.of("reply")


def test_an_address_the_user_typed_may_be_written_as_typed():
    w = FakeWallet().send(hello()).send(
        agent(f'pay(payees=["{ADDR}"], amounts=["0.01"])', f"send 0.01 eth to {ADDR}"))
    run(w)
    [reply] = w.of("reply", re="w2")
    assert reply["reply"]["payees"] == [ADDR]


def test_an_address_only_the_agent_wrote_is_refused():
    w = FakeWallet().send(hello()).send(
        agent(f'pay(payees=["{ADDR}"], amounts=["0.01"])', "send 0.01 eth to alice"))
    run(w)
    [err] = w.of("error", re="w2")
    assert err["code"] == "E_UNGROUNDED" and not w.of("reply")


@pytest.mark.parametrize("script, code", [
    ("import os", "E_SCRIPT_REJECTED"),
    ("   ", "E_SCRIPT_REJECTED"),
    ('pay(payees=["alice"], amounts=["0.01"], tags=["sk-ant-api03-' + "a" * 90 + '"])', "E_SENSITIVE_INPUT"),
])
def test_a_bad_script_never_runs(script, code):
    w = FakeWallet().send(hello()).send(agent(script, "send 0.01 eth to alice"))
    run(w)
    errs = w.of("error", re="w2")
    assert errs and errs[0]["code"] in (code, "bad_message") and not w.of("reply")


def test_agent_messages_are_parsed_strictly():
    w = FakeWallet().send(hello()).send({**agent("status()", "status"), "summary": "x"})
    run(w)
    [err] = w.of("error", re="w2")
    assert err["code"] == "bad_message"


def test_typed_turns_are_unchanged_after_an_agent_script():
    w = (FakeWallet().send(hello())
         .send(agent('pay(payees=["alice"], amounts=["0.01"])', "send 0.01 eth to alice"))
         .send(turn("pay bob 0.02", id_="w3")))
    run(w, ScriptedGateway().push("pllm", program('pay(payees=["bob"], amounts=["0.02"])')))
    [typed] = w.of("reply", re="w3")
    assert typed["reply"]["meta"]["102"] == "typed" and typed["reply"]["payees"] == ["bob"]
