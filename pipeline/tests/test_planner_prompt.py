"""Regression checks for the P-LLM system prompt."""
import json

import pytest

from pipeline.pllm.planner import SYSTEM, Planner, PlannerContext, compact_prompt

pytestmark = [pytest.mark.unit, pytest.mark.block("PL-PLLM")]


@pytest.mark.regression("pipeline D62")
def test_a_fetch_only_message_is_taught_as_chat():
    assert 'User: fetch $web1\n{"kind": "chat"' in SYSTEM
    assert "queues no request and is rejected" in SYSTEM
    assert "A program must queue at least one intent" in SYSTEM


@pytest.mark.regression("pipeline D62")
def test_web_pages_are_no_longer_listed_as_something_to_refuse():
    # fetch_web is a tool (for acting on a page); the refusal list must not contradict it.
    assert "(mainnet, real money, other chains)" in SYSTEM


@pytest.mark.regression("pipeline D139")
def test_unrelated_requests_are_taught_as_wallet_redirects():
    assert "creative work in any medium (even if the subject is this wallet)" in SYSTEM
    for message in ("teach me DP in cp dude", "hm, ok teach me knapsack problems",
                    "ok tell me a story about a king and queen"):
        _, _, example = SYSTEM.partition(f"User: {message}\n")
        assert example, f"Missing prompt example for {message!r}"
        assert json.loads(example.splitlines()[0]) == {
            "kind": "chat",
            "reply": "I can help with this testnet wallet. What would you like to do?",
            "script": None,
            "schemas": None,
        }


@pytest.mark.regression("pipeline D121")
def test_payment_support_comes_from_the_engines_assets():
    from pipeline.pllm.planner import capabilities, payment_support
    assert payment_support(["ETH", "USDC", "USDT"]) == "Payments and payment requests here support ETH, USDC, USDT."
    assert payment_support([]) == "Payments and payment requests here support ETH."
    assert "unsupported" not in capabilities(["ETH", "USDT"])


@pytest.mark.regression("pipeline D143")
def test_the_planner_is_told_to_ask_for_a_recurring_cap():
    from pipeline.catalog.spec import render

    assert "use the amount if the user gave none" not in render()
    assert "never assume one" in render(compact=True)
    # The compact prompt drops EXAMPLES, so the rule itself must survive it.
    full = Planner(None).system_prompt(PlannerContext())
    assert "21. Ask one question in chat when a recurring payment is missing a per-payment cap" in compact_prompt(full)


RECURRING = 'recurring(payees=["alice"], amounts=["0.01"], starts=["2099-01-01"], every=["month"], counts=[12], caps=["0.01"])'


@pytest.mark.regression("pipeline D143")
@pytest.mark.parametrize("script, earlier, message, asks", [
    (RECURRING, [], "pay alice 0.01 every month for 12 months", True),
    (RECURRING, [], "pay alice 0.01 monthly, at most 0.02 each", False),
    (RECURRING, [], "pay alice 0.01 monthly, cap it at 0.01", False),
    (RECURRING, ["pay alice 0.01 monthly"], "same as the amount", False),
    (RECURRING, ["pay alice 0.01 monthly", "ASKED"], "0.02", False),
    ('pay(payees=["alice"], amounts=["0.01"])', [], "pay alice 0.01", False),
])
def test_a_recurring_cap_the_user_never_gave_is_asked_for(script, earlier, message, asks):
    from langchain_core.messages import AIMessage, HumanMessage

    from pipeline.pllm.planner import CAP_QUESTION, memory_reply, needs_cap_question
    memory = [memory_reply("chat", CAP_QUESTION) if m == "ASKED" else HumanMessage(m) for m in earlier]
    assert all(isinstance(m, (AIMessage, HumanMessage)) for m in memory)
    assert needs_cap_question(script, memory, message) is asks


@pytest.mark.regression("pipeline D143")
def test_the_planner_turns_a_capless_recurring_program_into_the_question():
    from types import SimpleNamespace

    from pipeline.pllm.planner import CAP_QUESTION

    class Gateway:
        def invoke_json(self, *_, **__):
            return SimpleNamespace(data={"kind": "program", "reply": "Pay alice monthly.", "script": RECURRING,
                                         "schemas": None}, model="fake", backend="local")

    out = Planner(Gateway()).plan([], "pay alice 0.01 every month for 12 months", PlannerContext()).output
    assert out.kind == "chat" and out.reply == CAP_QUESTION and out.script is None


@pytest.mark.regression("pipeline D139")
def test_scope_reminder_follows_context_in_both_prompt_lengths():
    context = PlannerContext()
    full_prompt = Planner(None).system_prompt(context)
    for prompt in (full_prompt, compact_prompt(full_prompt)):
        _, marker, reminder = prompt.partition(f'{context.block()}\n\nFINAL SCOPE CHECK\n')
        assert marker
        assert "Omit any separate unrelated task from every field" in reminder
