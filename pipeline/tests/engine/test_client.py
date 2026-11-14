"""The engine socket client against the fake daemon."""
import time

import pytest

from pipeline.core.errors import PipelineError
from pipeline.engine.client import EngineClient, render_card
from pipeline.engine.context import load_context
from pipeline.tests.fixtures.fake_daemon import FakeDaemon
from pipeline.ui import ScriptedUI


@pytest.fixture
def daemon():
    d = FakeDaemon()
    yield d
    d.close()


def pay(**kw):
    return {"intent": "pay", "requested_at": int(time.time()), "payer": "savings", "payees": ["alice"],
            "amounts": ["0.01"], **kw}


def test_hello_and_context(daemon):
    c = EngineClient(daemon.path, ScriptedUI())
    assert c.connect()["network"] == "anvil"
    ctx = load_context(c, None, {"$doc1": ".pdf"})
    assert ctx.wallets == ["savings"] and ctx.default_payer == "savings"
    assert {"name": "alice", "tag": "rent"} in ctx.payees and "amount_gwei" in ctx.sql_schema
    block = ctx.block()
    assert "$doc1 (.pdf file)" in block and "saved payees: alice [rent], bob" in block


def test_reads_off_gives_a_note(daemon):
    daemon.reads = False
    ctx = load_context(EngineClient(daemon.path, ScriptedUI()), None, {})
    assert "reads are off" in ctx.engine_note and ctx.payees == []


def test_unreachable_engine():
    ctx = load_context(EngineClient("/tmp/no-such-engine.sock", ScriptedUI()), "savings", {})
    assert "isn't reachable" in ctx.engine_note
    with pytest.raises(PipelineError) as e:
        EngineClient("/tmp/no-such-engine.sock", ScriptedUI()).submit(pay())
    assert e.value.code == "E_ENGINE_UNREACHABLE"


def test_approve_card_with_password(daemon):
    ui = ScriptedUI(secrets=["pw"])
    done = EngineClient(daemon.path, ui).submit(pay(), [("inv.txt", b"hello")])
    assert done.ok and done.code == "ok"
    assert ui.shown[0][0].startswith("Approve") and "alice" in ui.shown[0][1]
    assert daemon.answers[0]["answer"] == {"kind": "secret", "secret": "pw"}
    assert daemon.received[0]["attachments"][0]["filename"] == "inv.txt"


def test_cancel_on_the_card(daemon):
    done = EngineClient(daemon.path, ScriptedUI(secrets=[None])).submit(pay())
    assert not done.ok and done.code == "declined"
    assert daemon.answers[0]["answer"] == {"kind": "cancel"}


def test_config_confirm_and_sequence(daemon):
    now = int(time.time())
    steps = [({"intent": "config", "requested_at": now, "changes": [
        {"change": "payee_add", "name": "rahul", "address": "0x52908400098527886E0F7030069857D2E4169EE7"}]}, []),
        ({**pay(), "payees": ["rahul"]}, [])]
    done = EngineClient(daemon.path, ScriptedUI(confirms=[True], secrets=["pw"])).sequence(steps)
    assert done.ok and [s["code"] for s in done.data["steps"]] == ["ok", "ok"]


def test_render_card_uses_engine_fields_only():
    text = render_card({"network": "anvil", "chain_id": 1, "payer_name": "savings", "payer_address": "0xA",
                        "balance_eth": "1", "payments": [{"payee_name": None, "payee_address": "0xB", "saved": False,
                                                          "amount_eth": "0.1", "over_cap": True}],
                        "total_eth": "0.1", "max_fee_eth": "0", "files": [], "notes": ["batched"]})
    assert "NOT A SAVED PAYEE" in text and "OVER CAP" in text and "Note: batched" in text
