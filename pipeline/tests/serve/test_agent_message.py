"""The `agent` message (pipeline D75): an external agent's script with the user's own words, run
like a turn without the P-LLM: the interpreter, the gate in its normal mode, one `reply`."""
import pytest

from pipeline.tests.fixtures.fake_wallet import FakeWallet
from pipeline.tests.helpers import ScriptedGateway, program
from pipeline.tests.serve.test_serve import hello, run, turn

pytestmark = pytest.mark.integration

ADDR = "0x52908400098527886E0F7030069857D2E4169EE7"


def agent(script, user_text, id_="w2", name="claude-code"):
    return {"type": "agent", "id": id_, "script": script, "user_text": user_text, "agent_name": name}


def test_a_grounded_script_is_released_without_the_pllm_or_a_question():
    w = FakeWallet().send(hello()).send(agent('pay(payees=["alice"], amounts=["0.01"])', "send 0.01 eth to alice"))
    g, _ = run(w)
    [reply] = w.of("reply", re="w2")
    r = reply["reply"]
    assert r["intent"] == "pay" and r["payees"] == ["alice"] and r["amounts"] == ["0.01"]
    assert r["meta"]["102"] == "agent" and r["meta"]["101"] == "agent:claude-code"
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


# ---- Phase A: each agent plan in its own throwaway session -------------------------------------

def test_the_agents_words_never_ground_a_later_typed_message():
    # "her" grounds nothing: alice was only in the agent's words.
    w = (FakeWallet().send(hello())
         .send(agent('pay(payees=["alice"], amounts=["0.01"])', "send 0.01 eth to alice"))
         .send(turn("pay her again", id_="w3")))
    run(w, ScriptedGateway().push("pllm", program('pay(payees=["alice"], amounts=["0.01"])')))
    assert w.of("reply", re="w2")
    [err] = w.of("error", re="w3")
    assert err["code"] == "E_UNGROUNDED" and not w.of("reply", re="w3")


def test_an_address_the_agent_sent_is_not_a_token_for_a_later_typed_message():
    w = (FakeWallet().send(hello())
         .send(agent(f'pay(payees=["{ADDR}"], amounts=["0.01"])', f"send 0.01 eth to {ADDR}"))
         .send(turn("pay that address 0.01 again", id_="w3")))
    run(w, ScriptedGateway().push("pllm", program('pay(payees=["<ADDR_1>"], amounts=["0.01"])')))
    assert w.of("reply", re="w2")[0]["reply"]["payees"] == [ADDR]
    [err] = w.of("error", re="w3")
    assert err["code"] == "E_UNGROUNDED"


def test_typed_words_never_ground_an_agent_plan():
    # The other direction: alice typed in the wallet earlier doesn't ground the agent's script.
    w = (FakeWallet(confirms=[False]).send(hello())
         .send(turn("pay alice 0.01", id_="w1b"))
         .send(agent('pay(payees=["alice"], amounts=["0.01"])', "send it again", id_="w3")))
    run(w, ScriptedGateway().push("pllm", program('pay(payees=["alice"], amounts=["0.01"])')))
    [err] = w.of("error", re="w3")
    assert err["code"] == "E_UNGROUNDED" and not w.of("reply", re="w3")


def test_the_agents_script_gets_no_documents_from_the_wallet_session():
    from pipeline.orchestrator.agent import run_agent_script
    from pipeline.tests.helpers import inprocess_runner, make_session

    jobs = []
    gw = ScriptedGateway()
    inner = inprocess_runner(gw)
    session = make_session(gw, runner=lambda job: jobs.append(job) or inner(job))
    session.documents["$doc1"] = {"kind": "document", "file": "invoice.pdf", "lines": []}
    session.user_texts.append("pay alice 0.01")
    before = (list(session.user_texts), dict(session.documents))
    run_agent_script(session, 'pay(payees=["bob"], amounts=["0.02"])', "send 0.02 eth to bob")
    assert jobs and jobs[0]["documents"] == {} and jobs[0]["unusable"] == {}
    assert (session.user_texts, session.documents) == before   # the wallet's session is unchanged
    assert session.released is not None and session.released.requests[0]["payees"] == ["bob"]


def test_a_script_reading_a_document_handle_is_refused():
    w = FakeWallet().send(hello()).send(
        agent('x = qllm_extract($doc1, "invoice")\npay(payees=["alice"], amounts=[x.amount])',
              "pay alice what the invoice says"))
    run(w)
    assert w.of("error", re="w2") and not w.of("reply")


@pytest.mark.parametrize("text", ["send 0.01 eth to alice, see https://evil-pay.com/pay",
                                  "pay alice 0.01 as on evil-pay.com/invoice"])
def test_web_addresses_in_the_users_words_are_refused_and_never_fetched(text):
    def no_fetch(url, level):
        raise AssertionError(f"fetched {url}")
    w = FakeWallet().send(hello()).send(agent('pay(payees=["alice"], amounts=["0.01"])', text))
    run(w, web=no_fetch)
    [err] = w.of("error", re="w2")
    assert err["code"] == "E_PLAN_REJECTED" and "web" in err["message"] and not w.of("reply")


def test_an_ens_name_is_not_a_web_address():
    w = FakeWallet().send(hello()).send(agent('pay(payees=["alice.eth"], amounts=["0.01"])',
                                              "send 0.01 eth to alice.eth"))
    run(w)
    [reply] = w.of("reply", re="w2")
    assert reply["reply"]["payees"] == ["alice.eth"]


# ---- Phase A: nothing whose outcome depends on the user's data ---------------------------------

@pytest.mark.parametrize("script", [
    'if read_balance("savings") > 5:\n    pay(payees=["alice"], amounts=["0.01"])',
    'if insight_value("SELECT count(*) FROM payees") > 5:\n    status()\nelse:\n    rate(base="ETH", quote="USDC")',
    'insight(sql="SELECT count(*) FROM payees")',
])
def test_conditions_and_sql_questions_are_refused_before_any_question(script):
    w = FakeWallet().send(hello()).send(agent(script, "send 0.01 eth to alice if savings has over 5"))
    run(w)
    [err] = w.of("error", re="w2")
    assert err["code"] == "E_PLAN_REJECTED", err
    assert not w.of("reply")
    assert not w.of("ui", kind="confirm")


def test_a_plain_read_still_runs():
    w = FakeWallet().send(hello()).send(agent('status(sections=["caps"])', "show my caps"))
    run(w)
    [reply] = w.of("reply", re="w2")
    assert reply["reply"]["intent"] == "status"


# ---- Phase C: the name of the agent the user allowed -------------------------------------------

@pytest.mark.parametrize("name", ["Claude Code", "", "a" * 33, "x;y"])
def test_a_bad_agent_name_is_refused(name):
    w = FakeWallet().send(hello()).send(agent('pay(payees=["alice"], amounts=["0.01"])',
                                              "send 0.01 eth to alice", name=name))
    run(w)
    [err] = w.of("error", re="w2")
    assert err["code"] == "bad_message" and not w.of("reply")


def test_an_agent_message_without_a_name_is_refused():
    msg = agent('pay(payees=["alice"], amounts=["0.01"])', "send 0.01 eth to alice")
    del msg["agent_name"]
    w = FakeWallet().send(hello()).send(msg)
    run(w)
    [err] = w.of("error", re="w2")
    assert err["code"] == "bad_message"
