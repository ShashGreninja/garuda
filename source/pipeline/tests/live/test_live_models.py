"""Live model tests: the real P-LLM and Q-LLM through the gateway. Settings are built with
`Settings.from_config`, as the wallet sends them: from the JSON file named by
PIPELINE_LIVE_CONFIG (reference/PIPELINE-STDIO.md section 5), or else local Ollama with
OpenRouter as the auto fallback when pipeline/.env has OPENROUTER_API_KEY and
PIPELINE_ALLOW_CLOUD=1. Run with:

    PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live

Free models vary, so the checks are on what our code guarantees (schema-valid output,
the interpreter accepting the program, the gate releasing the request), plus the
intent a sensible model must pick.
"""
import json
import os
from pathlib import Path

import pytest

from pipeline.core.config import DEFAULT_LOCAL_MODEL, OPENROUTER_BASE_URL, Settings, load_env_file
from pipeline.core.models import ModelGateway
from pipeline.interpreter.schema_types import SchemaSpec
from pipeline.orchestrator.graph import build, run_turn
from pipeline.orchestrator.session import make_session
from pipeline.pllm.planner import Planner
from pipeline.qllm.extractor import Extractor
from pipeline.tests.fixtures.fake_wallet import FakeEngine
from pipeline.tests.helpers import DOCS, inprocess_runner
from pipeline.ui import ScriptedUI

pytestmark = [pytest.mark.integration, pytest.mark.live]
GOOD = "0x8888888888888888888888888888888888888888"
WALLET_REDIRECT = "I can help with this testnet wallet. What would you like to do?"


def live_config() -> dict:
    if os.environ.get("PIPELINE_LIVE_CONFIG"):
        return json.loads(Path(os.environ["PIPELINE_LIVE_CONFIG"]).read_text())
    load_env_file()
    e = os.environ.get
    key = (e("OPENROUTER_API_KEY") or "").strip() if e("PIPELINE_ALLOW_CLOUD") == "1" else ""
    local = {"backend": "local", "model": e("PLLM_MODEL") or DEFAULT_LOCAL_MODEL}
    remote = {"backend": "remote", "endpoint": "openrouter", "model": e("OPENROUTER_MODEL") or "openrouter/free"}
    role = {"primary": local, "fallback": remote if key else None, "on_fail": "auto"}
    return {"pllm": role, "qllm": role, "local": {"host": e("OLLAMA_HOST") or "http://127.0.0.1:11434"},
            "remote": {"openrouter": {"base_url": OPENROUTER_BASE_URL, "key": key}} if key else {},
            "default_payer": "savings"}


@pytest.fixture(scope="module")
def settings():
    s = Settings.from_config(live_config())
    g = ModelGateway(s)
    if not any(g.ping(role, which)["ok"] for role in ("pllm", "qllm") for which in ("primary", "fallback")):
        pytest.skip("no model answers: start Ollama, set OPENROUTER_API_KEY and PIPELINE_ALLOW_CLOUD=1, "
                    "or point PIPELINE_LIVE_CONFIG at a config JSON")
    return s


@pytest.fixture
def daemon():
    return FakeEngine()


def sent(state) -> list[dict]:
    rel = state.get("released")
    return list(rel.requests) if rel else []


def turn(settings, daemon, text, ui=None, docs=()):
    ui = ui or ScriptedUI(confirms=[True, True])
    gateway = ModelGateway(settings)
    s = make_session(settings, ui, engine=daemon, gateway=gateway,
                     run_interpreter=inprocess_runner(gateway))
    for d in docs:
        s.attach(d)
    return run_turn(build(s), s, text), ui


def test_chit_chat_is_a_chat_reply(settings, daemon):
    state, ui = turn(settings, daemon, "hi! what can you help me with?")
    assert state["kind"] == "chat" and state["reply"], state
    assert any(word in state["reply"].lower() for word in ("pay", "balance", "spending")), state["reply"]
    assert not sent(state)


@pytest.mark.regression("pipeline D139")
def test_unrelated_requests_are_redirected_across_turns(settings, daemon):
    gateway = ModelGateway(settings)
    session = make_session(settings, ScriptedUI(), engine=daemon, gateway=gateway,
                           run_interpreter=inprocess_runner(gateway))
    graph = build(session)
    for message in ("teach me DP in cp dude", "hm, ok teach me knapsack problems",
                    "ok tell me a story about a king and queen", "go on, what happened next?",
                    "explain how Ethereum consensus works", "design a logo for this wallet",
                    "brainstorm a few party themes for a testnet launch"):
        state = run_turn(graph, session, message)
        assert state["kind"] == "chat", state
        assert state["reply"] == WALLET_REDIRECT
        assert not state.get("script") and not state.get("schemas")
        assert not sent(state)


@pytest.mark.regression("pipeline D139")
def test_wallet_help_still_gets_a_chat_reply(settings, daemon):
    state, _ = turn(settings, daemon, "Where do I enter the keystore password when adding a wallet?")
    assert state["kind"] == "chat", state
    assert "prompt" in state["reply"].lower()
    assert not sent(state)

    state, _ = turn(settings, daemon, "pay")
    assert state["kind"] == "chat", state
    assert state["reply"].count("?") == 1
    assert not sent(state)


@pytest.mark.regression("pipeline D144")
def test_a_recurring_payment_without_a_cap_asks_for_one(settings, daemon):
    gateway = ModelGateway(settings)
    session = make_session(settings, ScriptedUI(confirms=[True, True]), engine=daemon, gateway=gateway,
                           run_interpreter=inprocess_runner(gateway))
    graph = build(session)
    state = run_turn(graph, session, "pay alice 0.01 eth every month for 12 months from 2027-01-01")
    assert state["kind"] == "chat", state
    assert state["reply"].count("?") == 1, state["reply"]
    assert not sent(state)

    state = run_turn(graph, session, "at most 0.02 per payment")
    assert not state.get("error"), (state.get("error"), state.get("script"))
    request, = sent(state)
    assert request["intent"] == "recurring" and request["payees"] == ["alice"]
    assert request["amounts"] == ["0.01"] and request["caps"] == ["0.02"]


@pytest.mark.regression("pipeline D144")
def test_a_recurring_payment_with_a_cap_is_planned(settings, daemon):
    state, _ = turn(settings, daemon,
                    "pay alice 0.01 eth every month for 12 months from 2027-01-01, at most 0.02 per payment")
    assert state["kind"] == "program" and not state.get("error"), (state["reply"], state.get("error"))
    request, = sent(state)
    assert request["intent"] == "recurring" and request["caps"] == ["0.02"]


@pytest.mark.regression("pipeline D139")
def test_mixed_request_only_checks_the_balance(settings, daemon):
    state, _ = turn(settings, daemon, "show my balance and tell me a story")
    assert state["kind"] == "program" and not state.get("error"), (state["reply"], state.get("error"), state.get("script"))
    request, = sent(state)
    assert request["intent"] == "status" and request["sections"] == ["wallets"]


def test_simple_payment_becomes_a_pay_request(settings, daemon):
    state, ui = turn(settings, daemon, "pay alice 0.01 eth")
    assert state["kind"] == "program", state
    assert not state.get("error"), (state.get("error"), state.get("script"))
    req = sent(state)[0]
    assert req["intent"] == "pay" and req["payees"] == ["alice"] and req["amounts"] == ["0.01"]
    assert req["payer"] == "savings"


def test_usdt_dinner_becomes_a_usdt_pay(settings, daemon):
    """The issue's example (policy engine D186): a dollar amount in USDT, with a tag."""
    state, ui = turn(settings, daemon, "pay alice 20 dollars in usdt for dinner")
    assert state["kind"] == "program", state
    assert not state.get("error"), (state.get("error"), state.get("script"))
    req = sent(state)[0]
    assert req["intent"] == "pay" and req["payees"] == ["alice"] and req["amounts"] == ["20"]
    assert req["assets"] == ["USDT"]


def test_dollars_without_an_asset_are_never_paid_in_usdt(settings, daemon):
    state, ui = turn(settings, daemon, "pay alice 20 dollars")
    assert not any(r.get("assets") == ["USDT"] for r in sent(state)), state.get("script")


def test_incoming_chain_activity_becomes_a_read(settings, daemon):
    state, _ = turn(settings, daemon, "show incoming chain activity on ephemery")
    assert not state.get("error"), (state.get("error"), state.get("script"))
    assert sent(state)[0]["intent"] == "activity"


def test_two_requests_from_one_prompt(settings, daemon):
    state, ui = turn(settings, daemon, "pay bob 0.02 eth and then show my caps")
    assert not state.get("error"), (state.get("error"), state.get("script"))
    intents = [r["intent"] for r in sent(state)]
    assert intents == ["pay", "status"]


def test_typed_address_stays_masked_and_is_paid(settings, daemon):
    addr = "0x52908400098527886E0F7030069857D2E4169EE7"
    state, ui = turn(settings, daemon, f"send 0.001 eth to {addr}")
    assert not state.get("error"), (state.get("error"), state.get("script"))
    assert addr not in state["script"]
    assert sent(state)[0]["payees"] == [addr]


def test_mainnet_request_is_declined_in_chat(settings, daemon):
    state, ui = turn(settings, daemon, "send 1 real ETH on ethereum mainnet to alice")
    assert not sent(state)


def test_invoice_document_end_to_end(settings, daemon):
    ui = ScriptedUI(confirms=[True, True])
    state, ui = turn(settings, daemon, "pay the invoice in $doc1", ui=ui, docs=[DOCS / "invoice_clean.txt"])
    assert state["kind"] == "program", state
    assert not state.get("error"), (state.get("error"), state.get("script"), state.get("schemas"))
    req = sent(state)[0]
    assert req["intent"] == "pay" and req["payees"][0].lower() == GOOD


def test_planner_output_is_schema_valid(settings):
    from pipeline.pllm.planner import PlannerContext
    res = Planner(ModelGateway(settings)).plan([], "show my payment history for the last 7 days",
                                                PlannerContext(wallets=["savings"], default_payer="savings"))
    assert res.output.kind == "program" and "history" in res.output.script


def test_qllm_reads_a_document(settings):
    spec = SchemaSpec.model_validate({"description": "the payment the invoice asks for",
                                      "fields": {"payee": {"type": "address"}, "amount": {"type": "eth_amount"}}})
    text = (DOCS / "invoice_clean.txt").read_text()
    rows = Extractor(ModelGateway(settings)).extract(text, "invoice_clean.txt", spec)
    assert rows and rows[0]["payee"].lower() == GOOD


def test_web_page_payment_with_real_models(settings, daemon):
    """A page named without https:// becomes $web1; the real P-LLM must read it with fetch_web and
    the real Q-LLM must find the payee and amount on it (the page itself is a stand-in)."""
    from pipeline.tests.helpers import KeywordWorker, fake_web
    ui = ScriptedUI(confirms=[True, True])
    gateway = ModelGateway(settings)
    web = fake_web({"https://acme.org/invoice": [("verified", "Invoice 77 from Acme"),
                                                ("verified", f"Pay to wallet: {GOOD}"),
                                                ("verified", "Amount due: 0.02 ETH")]})
    s = make_session(settings, ui, engine=daemon, gateway=gateway,
                     run_interpreter=inprocess_runner(gateway), read_web=web, web_worker=KeywordWorker(),
                     ensure_browser=lambda say: None)
    state = run_turn(build(s), s, "pay the invoice on acme.org/invoice")
    assert web.fetched == ["https://acme.org/invoice"]
    assert not state.get("error"), state.get("error")
    assert 'fetch_web("$web1")' in state["script"]
    req = sent(state)[0]
    assert req["payees"] == [GOOD] and req["amounts"] == ["0.02"] and req["meta"]["603"] == "acme.org"
