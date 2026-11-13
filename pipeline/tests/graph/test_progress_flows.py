"""Which progress events whole turns emit: only LLM phases, plus the hidden engine handoff."""
from pathlib import Path

from pipeline.core.progress import Phase, Status
from pipeline.tests.helpers import (ADDR, ADDR2, Chat, FakeRunner, Scripted, make_session, payments, plan, route)

DOCS = Path(__file__).resolve().parent.parent / "fixtures" / "documents"
U, P, R, E = Phase.UNDERSTANDING, Phase.PLANNING, Phase.READING_DOCUMENT, Phase.ENGINE
S, D = Status.START, Status.END


def chat(**kw):
    g, seen = Scripted(), []
    c = Chat(make_session(g, FakeRunner(), progress=seen.append, **kw))
    return c, g, seen


def pairs(seen):
    out = [(e.phase, e.status) for e in seen]
    seen.clear()
    return out


def test_chat_turn_is_one_understanding_phase():
    c, g, seen = chat()
    g.push("router", route("chat", reply="Gas is the fee for running a transaction."))
    c.say("what is gas?")
    assert pairs(seen) == [(U, S), (U, D)]


def test_payment_turn_understands_plans_then_hands_over():
    c, g, seen = chat()
    g.push("router", route()).push("planner", plan("alice", "2", "ETH"))
    assert c.say("pay 2 eth to alice")[1] == "done"
    assert pairs(seen) == [(U, S), (U, D), (P, S), (P, D), (E, S), (E, D)]


def test_question_turn_has_no_engine_handoff():
    c, g, seen = chat()
    g.push("router", route()).push("planner", plan("this person", "2", "ETH"))
    assert c.say("pay 2 eth to this person")[1] == "asked"
    assert pairs(seen) == [(U, S), (U, D), (P, S), (P, D)]


def test_document_turn_reads_the_document_as_one_phase():
    text = (DOCS / "payment_conflict.txt").read_text(encoding="utf-8")
    c, g, seen = chat(documents={"invoice.txt": text})
    g.push("router", route()).push("planner", plan("$doc1"))
    g.push("reader", payments((ADDR, "0.25", "ETH", "Vinay Kumar"), (ADDR2, "0.25", "ETH", "Vinay Kumar")))
    assert c.say("pay the invoice in $doc1")[1] == "asked"
    assert pairs(seen) == [(U, S), (U, D), (P, S), (P, D), (R, S), (R, D)]
    assert c.say("1")[1] == "done"
    assert pairs(seen)[-2:] == [(E, S), (E, D)]
