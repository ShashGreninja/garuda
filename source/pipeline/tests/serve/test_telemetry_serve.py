"""Telemetry through pipeline.serve (reference/OBSERVABILITY.md): a `turn` with the front end's
`trace` gives one linked set of spans on stderr, with codes and counts only, never the words."""
import json

import pytest

from pipeline.tests.fixtures.fake_wallet import FakeWallet
from pipeline.tests.helpers import ScriptedGateway, chat, program
from pipeline.tests.serve.test_serve import hello, run, turn

pytestmark = pytest.mark.integration

TP = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
TRACE = "4bf92f3577b34da6a3ce929d0e0e4736"


def ot(err: str) -> list[dict]:
    return [json.loads(line[3:]) for line in err.splitlines() if line.startswith("OT ")]


@pytest.fixture(autouse=True)
def on(monkeypatch):
    monkeypatch.setenv("EF_OTEL", "1")
    monkeypatch.delenv("EF_OTEL_PARENT", raising=False)


def test_a_program_turn_is_one_trace_under_the_wallets_span(capsys):
    w = FakeWallet().send(hello()).send(turn("pay alice 0.01", trace=TP))
    run(w, ScriptedGateway().push("pllm", program('pay(payees=["alice"], amounts=["0.01"])')))
    assert w.of("reply"), w.got
    err = capsys.readouterr().err
    got = ot(err)
    spans = {s["name"]: s for s in got if s["k"] == "span"}
    message = [s for s in got if s.get("name") == "pipeline.message" and s["attrs"]["msg.type"] == "turn"][0]
    assert message["trace"] == TRACE and message["parent"] == "00f067aa0ba902b7"
    assert message["attrs"]["result.code"] == "ok"
    for name in ("pipeline.ingest", "pipeline.plan", "pipeline.interpret", "pipeline.release"):
        assert spans[name]["trace"] == TRACE, name
        assert spans[name]["parent"] == message["span"], name
    assert spans["pipeline.plan"]["attrs"]["reply.kind"] == "program"
    assert spans["pipeline.release"]["attrs"]["gate.mode"] == "single"
    counts = {(m["name"], tuple(sorted(m["labels"].items()))) for m in got if m["k"] == "count"}
    assert ("ef_pipeline_gate_total", (("outcome", "ok"),)) in counts
    assert ("ef_pipeline_messages_total", (("code", "ok"), ("type", "turn"))) in counts
    ot_text = "\n".join(line for line in err.splitlines() if line.startswith("OT "))
    assert "alice" not in ot_text and "0.01" not in ot_text and "pay(" not in ot_text


def test_a_turn_that_fails_records_its_code(capsys):
    w = FakeWallet().send(hello()).send(turn("hello there", trace=TP))
    run(w, ScriptedGateway().push("pllm", program('pay(payees=["mallory"], amounts=["5"])')))
    got = ot(capsys.readouterr().err)
    [message] = [s for s in got if s.get("name") == "pipeline.message" and s["attrs"]["msg.type"] == "turn"]
    assert message["error"] and message["attrs"]["result.code"].startswith("E_")
    gate = [m for m in got if m["k"] == "count" and m["name"] == "ef_pipeline_gate_total"]
    assert gate and gate[0]["labels"]["outcome"] == message["attrs"]["result.code"]


def test_a_chat_turn_and_a_bad_trace(capsys):
    w = FakeWallet().send(hello()).send(turn("hi", trace=TP)).send(turn("hi", id_="w3", trace="00-nope"))
    run(w, ScriptedGateway().push("pllm", chat("Hi!")))
    [bad] = w.of("error")
    assert bad["re"] == "w3" and bad["code"] == "bad_message"
    spans = [s for s in ot(capsys.readouterr().err) if s["k"] == "span"]
    assert {s["name"] for s in spans} >= {"pipeline.message", "pipeline.plan"}
    assert "pipeline.interpret" not in {s["name"] for s in spans}


def test_without_ef_otel_the_trace_field_is_still_accepted_and_nothing_is_written(monkeypatch, capsys):
    monkeypatch.delenv("EF_OTEL")
    w = FakeWallet().send(hello()).send(turn("hi", trace=TP))
    run(w, ScriptedGateway().push("pllm", chat("Hi!")))
    assert w.of("reply")
    assert "OT " not in capsys.readouterr().err
