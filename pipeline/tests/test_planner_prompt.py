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


@pytest.mark.regression("pipeline D135")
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


@pytest.mark.regression("pipeline D135")
def test_scope_reminder_follows_context_in_both_prompt_lengths():
    context = PlannerContext()
    full_prompt = Planner(None).system_prompt(context)
    for prompt in (full_prompt, compact_prompt(full_prompt)):
        _, marker, reminder = prompt.partition(f'{context.block()}\n\nFINAL SCOPE CHECK\n')
        assert marker
        assert "omit the unrelated task before writing the script and reply" in reminder
