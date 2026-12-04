"""The P-LLM prompt keeps the rule that a bare "fetch $web1" is a chat, not a program with no request."""
import pytest

from pipeline.pllm.planner import SYSTEM

pytestmark = [pytest.mark.unit, pytest.mark.regression("pipeline D62"), pytest.mark.block("PL-PLLM")]


def test_a_fetch_only_message_is_taught_as_chat():
    assert 'User: fetch $web1\n{"kind": "chat"' in SYSTEM
    assert "queues no request and is rejected" in SYSTEM
    assert "A program must queue at least one intent" in SYSTEM


def test_web_pages_are_no_longer_listed_as_something_to_refuse():
    # fetch_web is a tool (for acting on a page); the refusal list must not contradict it.
    assert "(mainnet, real money, other chains)" in SYSTEM


@pytest.mark.regression("pipeline D121")
def test_payment_support_comes_from_the_engines_assets():
    from pipeline.pllm.planner import capabilities, payment_support
    assert payment_support(["ETH", "USDC", "USDT"]) == "Payments and payment requests here support ETH, USDC, USDT."
    assert payment_support([]) == "Payments and payment requests here support ETH."
    assert "unsupported" not in capabilities(["ETH", "USDT"])
