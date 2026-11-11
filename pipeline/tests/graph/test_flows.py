"""Whole conversations through the LangGraph interpreter, with scripted models and a fake engine."""
from pathlib import Path

from pipeline.core.errors import PipelineError
from pipeline.tests.helpers import (ADDR, ADDR2, Chat, FakeRunner, Scripted, make_session, payments, plan, route,
                                    settings_for_tests)

DOCS = Path(__file__).resolve().parent.parent / "fixtures" / "documents"


def chat(**kw):
    g = Scripted()
    r = kw.pop("runner", None) or FakeRunner()
    return Chat(make_session(g, r, **kw)), g, r


def test_happy_path():
    c, g, r = chat()
    g.push("router", route()).push("planner", plan("alice", "2", "ETH"))
    reply, outcome = c.say("pay 2 eth to alice")
    assert outcome == "done" and "sent" in reply
    assert r.runs[0]["payload"] == {"intent": "pay", "payer": "savings", "payees": ["alice"], "amounts": ["2"]}


def test_vague_payee_is_asked_then_answered():
    c, g, r = chat()
    g.push("router", route()).push("planner", plan("this person", "2", "ETH"))
    reply, outcome = c.say("pay 2 eth to this person")
    assert outcome == "asked" and "this person" in reply and not r.runs
    g.push("router", route("answer_pending")).push("planner", plan("alice"))
    _, outcome = c.say("alice")
    assert outcome == "done" and r.runs[0]["payload"]["payees"][0] == "alice"


def test_address_flow_with_missing_unit_and_masking():
    c, g, r = chat()
    g.push("router", route()).push("planner", plan("<ADDR_1>", "0.5"))
    reply, outcome = c.say(f"send 0.5 to {ADDR}")
    assert outcome == "asked" and "ETH, gwei or wei" in reply
    g.push("router", route("answer_pending")).push("planner", plan(unit="ETH"))
    _, outcome = c.say("eth")
    assert outcome == "done" and r.runs[0]["payload"]["payees"][0] == ADDR
    # no model ever saw the raw address
    assert all(ADDR.lower() not in str(call).lower() for call in g.calls)


def test_chat_turn_does_nothing():
    c, g, r = chat()
    g.push("router", route("chat", reply="Gas is the fee for running a transaction."))
    reply, outcome = c.say("what is gas?")
    assert outcome == "chat" and "fee" in reply and not r.runs
    assert [call["role"] for call in g.calls] == ["router"]


def test_chat_during_a_pending_question_repeats_the_question():
    c, g, r = chat()
    g.push("router", route()).push("planner", plan("alice", "2"))
    c.say("pay 2 to alice")
    g.push("router", route("chat", reply="Gwei is a billionth of an ETH."))
    reply, outcome = c.say("what's gwei?")
    assert "billionth" in reply and "Still waiting" in reply and "ETH, gwei or wei" in reply
    g.push("router", route("answer_pending")).push("planner", plan(unit="ETH"))
    assert c.say("eth")[1] == "done"


def test_cancel_at_a_pause():
    c, g, r = chat()
    g.push("router", route()).push("planner", plan("alice"))
    c.say("pay alice")
    reply, outcome = c.say("cancel")
    assert outcome == "cancelled" and "Nothing was sent" in reply
    assert len(g.calls) == 2  # cancel needed no model


def test_router_cancel_mode():
    c, g, r = chat()
    g.push("router", route()).push("planner", plan("alice"))
    c.say("pay alice")
    g.push("router", route("cancel"))
    assert c.say("actually forget about that payment")[1] == "cancelled"


def test_unsaved_payee_confirm_yes_goes_to_engine_by_name():
    c, g, r = chat()
    g.push("router", route()).push("planner", plan("carol", "1", "ETH"))
    reply, _ = c.say("pay 1 eth to carol")
    assert "carol" in reply and "yes / no" in reply
    _, outcome = c.say("yes")
    assert outcome == "done" and r.runs[0]["payload"]["payees"][0] == "carol"


def test_typo_of_a_saved_name_is_a_new_payee_never_a_suggestion():
    """The pipeline holds no payee list to suggest from: a near-miss is just an unsaved name."""
    c, g, r = chat()
    g.push("router", route()).push("planner", plan("alcie", "1", "ETH"))
    reply, outcome = c.say("pay 1 eth to alcie")
    assert outcome == "asked" and "alcie" in reply and "alice" not in reply
    _, outcome = c.say("yes")
    assert outcome == "done" and r.runs[0]["payload"]["payees"][0] == "alcie"


def test_prompts_never_contain_the_saved_payee_list():
    c, g, r = chat(runner=FakeRunner(payees={"alice": ADDR2, "zebedee": ADDR}))
    g.push("router", route()).push("planner", plan("alice", "1", "ETH"))
    assert c.say("pay 1 eth to alice")[1] == "done"
    for call in g.calls:
        assert "KNOWN PAYEES" not in call["system"]
        assert "zebedee" not in call["system"] and not any("zebedee" in m for m in call["messages"])


def test_engine_is_asked_once_per_name_per_task():
    c, g, r = chat()
    before = r.lists.count("payee")
    g.push("router", route()).push("planner", plan("alice", "1", "ETH"))
    assert c.say("pay 1 eth to alice")[1] == "done"
    # one lookup for 'alice' (validate, prepare and flow_policy share it) + one refresh after the run
    assert r.lists.count("payee") - before == 2
    assert c.session.payee_lookups == {}      # forgotten when the task ends


def test_payee_saved_by_the_engine_during_a_run_is_masked_afterwards():
    class SavesCarol(FakeRunner):
        def __call__(self, cmd, **kw):
            if cmd[-1] != "list":
                self.payees["carol"] = ADDR
            return super().__call__(cmd, **kw)

    c, g, r = chat(runner=SavesCarol())
    assert "carol" not in c.session.directory.mask_payees
    g.push("router", route()).push("planner", plan("carol", "1", "ETH"))
    c.say("pay 1 eth to carol")
    assert c.say("yes")[1] == "done"
    assert "carol" in c.session.directory.mask_payees


def test_no_to_unsaved_payee_cancels():
    c, g, r = chat()
    g.push("router", route()).push("planner", plan("carol", "1", "ETH"))
    c.say("pay 1 eth to carol")
    assert c.say("no")[1] == "cancelled" and not r.runs


def test_clarify_limit():
    c, g, r = chat()
    for text in ["pay", "him", "her", "them"]:
        g.push("router", route("answer_pending" if text != "pay" else "act")).push("planner", plan(text if text != "pay" else None))
    outs = [c.say(t) for t in ["pay", "him", "her", "them"]]
    assert outs[-1][1] == "error" and "still don't have" in outs[-1][0]


def test_unsupported_request_keeps_the_conversation_for_the_follow_up():
    c, g, r = chat()
    g.push("router", route()).push("planner", plan(empty=True, unsupported="multiple_payments"))
    reply, outcome = c.say("pay alice 1 eth and bob 2 eth")
    assert outcome == "error" and "one payment at a time" in reply
    g.push("router", route()).push("planner", plan("alice", "1", "ETH"))
    reply, outcome = c.say("alice first")
    # two amounts were mentioned since the task started, so the engine isn't called before a yes
    assert outcome == "asked" and "more than one amount" in reply
    assert c.say("yes")[1] == "done" and r.runs[0]["payload"] == {"intent": "pay", "payer": "savings", "payees": ["alice"], "amounts": ["1"]}


def test_model_unavailable_keeps_the_pending_task():
    c, g, r = chat()
    g.push("router", route()).push("planner", plan("alice", "2"))
    c.say("pay 2 to alice")
    g.push("router", PipelineError("E_MODEL_UNAVAILABLE", detail="local: ConnectError"))
    reply, outcome = c.say("eth")
    assert outcome == "error" and "Nothing was sent" in reply
    g.push("router", route("answer_pending")).push("planner", plan(unit="ETH"))
    assert c.say("eth")[1] == "done"


def test_engine_stopped_is_reported():
    c, g, r = chat(runner=FakeRunner(exit_code=1))
    g.push("router", route()).push("planner", plan("alice", "5", "ETH"))
    reply, outcome = c.say("pay 5 eth to alice")
    assert outcome == "stopped" and "exit code 1" in reply


def test_engine_missing_is_reported():
    c, g, r = chat(runner=FakeRunner(exit_code=127))
    g.push("router", route()).push("planner", plan("alice", "5", "ETH"))
    reply, outcome = c.say("pay 5 eth to alice")
    assert outcome == "error" and "isn't reachable" in reply


def test_secret_is_rejected_before_any_model():
    c, g, r = chat()
    reply, outcome = c.say("pay alice 1 eth, my key is 0x" + "ab" * 32)
    assert outcome == "rejected" and "private key" in reply
    assert not g.calls and not c.session.vault.entries
    # nothing of it reached the graph's memory either
    state = c.graph.get_state({"configurable": {"thread_id": "cli"}})
    assert not state.values


def test_document_flow_with_conflict_requires_a_pick():
    text = (DOCS / "payment_conflict.txt").read_text(encoding="utf-8")
    c, g, r = chat(documents={"invoice.txt": text})
    g.push("router", route()).push("planner", plan("$doc1"))
    g.push("reader", payments((ADDR, "0.25", "ETH", "Vinay Kumar"), (ADDR2, "0.25", "ETH", "Vinay Kumar")))
    reply, outcome = c.say("pay the invoice in $doc1")
    assert outcome == "asked" and ADDR in reply and ADDR2 in reply and "fraud" in reply
    # memory keeps no address
    state = c.graph.get_state({"configurable": {"thread_id": "cli"}}).values
    assert all(ADDR not in m.content and ADDR2 not in m.content for m in state["messages"])
    _, outcome = c.say("1")
    assert outcome == "done" and r.runs[0]["payload"] == {"intent": "pay", "payer": "savings", "payees": [ADDR], "amounts": ["0.25"]}
    # the planner never saw document text
    assert all("PAYMENT ADVICE" not in str(call) for call in g.calls if call["role"] != "reader")


def test_document_amount_conflicting_with_typed_amount_is_confirmed():
    text = (DOCS / "payment_ok.txt").read_text(encoding="utf-8")
    c, g, r = chat(documents={"invoice.txt": text})
    g.push("router", route()).push("planner", plan("$doc1", "2", "ETH"))
    g.push("reader", payments((ADDR, "0.25", "ETH", "Vinay Kumar")))
    c.say("pay 2 eth for the invoice $doc1")
    reply, _ = c.say("1")
    assert "document says 0.25 ETH" in reply
    assert c.say("yes")[1] == "done" and r.runs[0]["payload"]["amounts"][0] == "0.25"


def test_new_request_while_pending_replaces_only_for_another_utility():
    c, g, r = chat()
    g.push("router", route()).push("planner", plan("alice"))
    c.say("pay alice")
    g.push("router", route()).push("planner", plan(amount="3", unit="ETH"))
    assert c.say("3 eth")[1] == "done" and r.runs[0]["payload"]["amounts"][0] == "3"


def test_unclear_without_task():
    c, g, r = chat()
    g.push("router", route("unclear"))
    reply, outcome = c.say("hmm")
    assert outcome == "chat" and "pay 0.1 eth to alice" in reply


def test_engine_unreachable_directory_still_works_with_default_payer():
    c, g, r = chat(runner=FakeRunner(list_ok=False))
    assert not c.session.directory.available
    g.push("router", route()).push("planner", plan("alice", "1", "ETH"))
    assert c.say("pay 1 eth to alice")[1] == "done"


def test_cloud_fallback_never_sees_names_or_addresses():
    """Full graph with the real gateway: local fails, cloud answers; inspect what the cloud got."""
    from langchain_core.messages import AIMessage

    from pipeline.core.models import ModelGateway

    seen = []

    class Cloud:
        def __init__(self, replies):
            self.replies = replies

        def invoke(self, messages):
            seen.append(" ".join(m.content for m in messages))
            return AIMessage(self.replies.pop(0))

    class Down:
        def invoke(self, messages):
            raise ConnectionError("ollama down")

    replies = ['{"mode": "act", "utilities": ["eth_transfer"], "reply": null}',
               '{"calls": [{"payer": "<WALLET_1>", "payee_kind": "address", "payee": "<ADDR_1>", "amount": "1",'
               ' "amount_words": null, "unit": "ETH"}], "missing": [], "unsupported": null}']
    settings = settings_for_tests(backends=("local", "cloud"), allow_cloud=True, openrouter_api_key="k")
    cloud = Cloud(replies)
    gw = ModelGateway(settings, factory=lambda b, role, schema: Down() if b == "local" else cloud)
    r = FakeRunner()
    c = Chat(make_session(gw, r, settings=settings))
    reply, outcome = c.say(f"send 1 eth from savings to {ADDR2}")
    assert outcome == "done", reply
    assert r.runs[0]["payload"] == {"intent": "pay", "payer": "savings", "payees": [ADDR2], "amounts": ["1"]}
    joined = " ".join(seen)
    assert "savings" not in joined and "alice" not in joined and ADDR2.lower() not in joined.lower()
