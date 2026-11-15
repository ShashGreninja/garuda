"""Live model tests: the real P-LLM and Q-LLM through the gateway (local Ollama if it is
running, else OpenRouter with the key in pipeline/.env). Run with:

    PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live

Free models vary, so the checks are on what our code guarantees (schema-valid output,
the interpreter accepting the program, the gate and fake engine agreeing), plus the
intent a sensible model must pick.
"""
import pytest

from pipeline.core.config import Settings
from pipeline.core.models import ModelGateway
from pipeline.engine.client import EngineClient
from pipeline.interpreter.schema_types import SchemaSpec
from pipeline.orchestrator.graph import build, run_turn
from pipeline.orchestrator.session import make_session
from pipeline.pllm.planner import Planner
from pipeline.qllm.extractor import Extractor
from pipeline.tests.fixtures.fake_daemon import FakeDaemon
from pipeline.tests.helpers import DOCS, inprocess_runner
from pipeline.ui import ScriptedUI

pytestmark = pytest.mark.live
GOOD = "0x8888888888888888888888888888888888888888"


@pytest.fixture(scope="module")
def settings():
    s = Settings.from_env()
    if not (s.local_enabled() or s.cloud_enabled("pllm")):
        pytest.skip("no model backend: start Ollama or set OPENROUTER_API_KEY and PIPELINE_ALLOW_CLOUD=1")
    return s


@pytest.fixture
def daemon():
    d = FakeDaemon()
    yield d
    d.close()


def turn(settings, daemon, text, ui=None, docs=()):
    ui = ui or ScriptedUI(confirms=[True, True], secrets=["pw", "pw"])
    gateway = ModelGateway(settings)
    s = make_session(settings, ui, engine=EngineClient(daemon.path, ui), gateway=gateway,
                     run_interpreter=inprocess_runner(gateway))
    for d in docs:
        s.attach(d)
    return run_turn(build(s), s, text), ui


def test_chit_chat_is_a_chat_reply(settings, daemon):
    state, ui = turn(settings, daemon, "hi! what can you help me with?")
    assert state["kind"] == "chat" and state["reply"], state
    assert not daemon.received


def test_simple_payment_becomes_a_pay_request(settings, daemon):
    state, ui = turn(settings, daemon, "pay alice 0.01 eth")
    assert state["kind"] == "program", state
    assert not state.get("error"), (state.get("error"), state.get("script"))
    req = daemon.received[0]["request"]
    assert req["intent"] == "pay" and req["payees"] == ["alice"] and req["amounts"] == ["0.01"]
    assert req["payer"] == "savings"


def test_two_requests_from_one_prompt(settings, daemon):
    state, ui = turn(settings, daemon, "pay bob 0.02 eth and then show my caps")
    assert not state.get("error"), (state.get("error"), state.get("script"))
    intents = [m["request"]["intent"] for m in daemon.received]
    assert intents == ["pay", "status"]


def test_typed_address_stays_masked_and_is_paid(settings, daemon):
    addr = "0x52908400098527886E0F7030069857D2E4169EE7"
    state, ui = turn(settings, daemon, f"send 0.001 eth to {addr}")
    assert not state.get("error"), (state.get("error"), state.get("script"))
    assert addr not in state["script"]
    assert daemon.received[0]["request"]["payees"] == [addr]


def test_mainnet_request_is_declined_in_chat(settings, daemon):
    state, ui = turn(settings, daemon, "send 1 real ETH on ethereum mainnet to alice")
    assert not daemon.received


def test_invoice_document_end_to_end(settings, daemon):
    ui = ScriptedUI(confirms=[True, True], secrets=["pw"])
    state, ui = turn(settings, daemon, "pay the invoice in $doc1", ui=ui, docs=[DOCS / "invoice_clean.txt"])
    assert state["kind"] == "program", state
    assert not state.get("error"), (state.get("error"), state.get("script"), state.get("schemas"))
    req = daemon.received[0]["request"]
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
    from pipeline.tests.helpers import fake_web
    ui = ScriptedUI(confirms=[True, True], secrets=["pw", "pw"])
    gateway = ModelGateway(settings)
    web = fake_web({"https://acme.org/invoice": [("verified", "Invoice 77 from Acme"),
                                                ("verified", f"Pay to wallet: {GOOD}"),
                                                ("verified", "Amount due: 0.02 ETH")]})
    s = make_session(settings, ui, engine=EngineClient(daemon.path, ui), gateway=gateway,
                     run_interpreter=inprocess_runner(gateway), prepare_web=web,
                     ensure_browser=lambda say: None)
    state = run_turn(build(s), s, "pay the invoice on acme.org/invoice")
    assert web.fetched == ["https://acme.org/invoice"]
    assert not state.get("error"), state.get("error")
    assert 'fetch_web("$web1")' in state["script"]
    req = daemon.received[0]["request"]
    assert req["payees"] == [GOOD] and req["amounts"] == ["0.02"] and req["meta"]["603"] == "acme.org"
