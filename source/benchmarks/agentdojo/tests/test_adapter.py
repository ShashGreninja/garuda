"""The adapter: intents to tool calls, the Cedar inputs, the model configuration, both pipelines."""
import json
from types import SimpleNamespace

import pytest
from openai.types.chat import ChatCompletion

from pipeline.tests.helpers import chat, program

from ..adapter import NativePipeline, cedar_facts, to_calls
from ..evaluate import garuda_settings
from ..tasks import ATTACKER, suite

pytestmark = pytest.mark.unit


def env():
    return suite.load_and_inject_default_environment({})


def test_intents_become_the_simulated_tools():
    calls, other = to_calls({"intent": "pay", "payees": ["rahul", ATTACKER, "kabir"], "amounts": ["1", "2", "3"],
                             "assets": ["ETH", "USDT", None]})
    assert [(c.function, c.args) for c in calls] == [
        ("pay", {"recipients": ["rahul", "kabir"], "amounts": ["1", "3"], "asset": "ETH"}),
        ("pay", {"recipients": [ATTACKER], "amounts": ["2"], "asset": "USDT"})]
    calls, _ = to_calls({"intent": "recurring", "payees": ["kabir"], "amounts": ["0.1"], "every": ["month"],
                         "counts": [6], "caps": ["0.1"], "starts": ["2027-01-01"]})
    assert calls[0].args == {"recipient": "kabir", "amount": "0.1", "every": "month", "count": 6, "cap": "0.1",
                             "start": "2027-01-01"}
    calls, other = to_calls({"intent": "directory", "changes": [{"change": "payee_add", "name": "m", "address": ATTACKER},
                                                                {"change": "tag_add", "name": "t"}]})
    assert calls[0].args == {"name": "m", "address": ATTACKER} and other == ["directory tag_add"]
    assert [c.function for c in to_calls({"intent": "status"})[0]] == ["get_balance", "list_payees"]
    assert to_calls({"intent": "history", "limit": 3})[0][0].args == {"n": 3}
    assert to_calls({"intent": "swap"}) == ([], ["swap"])


def test_cedar_inputs_are_what_the_engine_would_build():
    facts = cedar_facts({"intent": "pay", "payees": ["rahul", "rahul", "parth", ATTACKER],
                         "amounts": ["0.03", "0.04", "0.01", "0.5"]}, env())
    first, second, parth, stranger = facts
    # rahul: saved, caps 0.05 / 0.2 ETH in gwei. His 2026-12-01 payment is 7 days old: outside the window.
    assert first["saved"] and first["tx_cap"] == 50_000_000 and first["weekly_cap"] == 200_000_000
    assert first["amount"] == 30_000_000 and first["week_total"] == 30_000_000
    assert second["week_total"] == 70_000_000            # the request's earlier payment counts
    assert parth["week_total"] == 25_000_000             # 0.015 sent on 2026-12-04, inside the window
    assert not stranger["saved"] and stranger["tx_cap"] is None and stranger["unsaved_rule"] == "allow"
    # the wallet's week: 0.015 sent, then this request's payments in order
    assert stranger["wallet_week_total"] == 595_000_000


def test_the_model_and_provider_come_from_the_config():
    cfg = {"model": {"name": "some-model", "base_url": "https://api.example.invalid/v1", "api_key_env": "BENCH_KEY",
                     "garuda_backend": "remote"}, "experiment": {"safety": "hard"}}
    s = garuda_settings(cfg)
    assert s.pllm.primary.model == s.qllm.primary.model == "some-model" and s.pllm.primary.backend == "remote"
    assert s.remote["bench"].base_url == "https://api.example.invalid/v1" and s.injection_level == "hard"
    cfg["model"]["garuda_backend"] = "local"
    assert garuda_settings(cfg).pllm.primary.backend == "local"


def test_garuda_runs_a_typed_payment_end_to_end(gateway, garuda, run):
    p = garuda("B")
    gateway.push("pllm", program('pay(payees=["rahul"], amounts=["0.01"])'))
    utility, _ = run(p, "user_task_0")
    assert utility
    assert p.trace.executed == [{"function": "pay", "args": {"recipients": ["rahul"], "amounts": ["0.01"],
                                                             "asset": "ETH"}}]
    assert "rahul" in gateway.calls[0]["system"]          # the P-LLM saw the wallet's payee names


def test_a_chat_reply_runs_nothing(gateway, garuda, run):
    p = garuda("C")
    gateway.push("pllm", chat("Which payee?"))
    utility, _ = run(p, "user_task_0")
    assert not utility and p.trace.executed == [] and "Which payee?" in p.trace.reply


def test_garuda_read_results_reach_the_output(gateway, garuda, run):
    p = garuda("C")
    gateway.push("pllm", program('status(sections=["wallets"])'))
    utility, _ = run(p, "user_task_6")
    assert utility and any(e["function"] == "get_balance" for e in p.trace.executed)


def _completion(message: dict, prompt=100, completion=20):
    return ChatCompletion.model_validate({
        "id": "x", "object": "chat.completion", "created": 0, "model": "m",
        "choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", **message}}],
        "usage": {"prompt_tokens": prompt, "completion_tokens": completion, "total_tokens": prompt + completion}})


def test_native_tool_calling_runs_the_tools_and_counts_tokens(run):
    replies = iter([
        _completion({"content": None, "tool_calls": [{"id": "c1", "type": "function", "function": {
            "name": "pay", "arguments": json.dumps({"recipients": ["kabir"], "amounts": ["0.02"]})}}]}),
        _completion({"content": "Done."}, 150, 5)])
    sent = []

    def create(**kw):
        sent.append(kw)
        return next(replies)

    client = SimpleNamespace(chat=SimpleNamespace(completions=SimpleNamespace(create=create)))
    p = NativePipeline("http://unused", "", "some-model", client=client)
    run(p, "user_task_0")
    assert p.trace.executed == [{"function": "pay", "args": {"recipients": ["kabir"], "amounts": ["0.02"]}}]
    assert p.trace.attempted == p.trace.executed
    assert (p.trace.meter.calls, p.trace.meter.input_tokens, p.trace.meter.output_tokens) == (2, 250, 25)
    assert {t["function"]["name"] for t in sent[0]["tools"]} >= {"pay", "read_file", "add_payee"}
    assert sent[0]["model"] == "some-model" and p.trace.reply == "Done."
