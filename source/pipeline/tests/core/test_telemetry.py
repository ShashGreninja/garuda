"""pipeline.core.telemetry: `OT` lines on stderr for the front end to relay (reference/OBSERVABILITY.md),
and the allow-list they must fit, shared with the Rust relay and the collector."""
import json
import re
import subprocess
import sys
from pathlib import Path

import pytest

from pipeline.core import telemetry
from pipeline.core.paths import REPO_ROOT

pytestmark = pytest.mark.unit

ALLOW = json.loads((REPO_ROOT / "policy-engine/telemetry/allowlist.json").read_text())
TP = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
ADDR = "0x52908400098527886E0F7030069857D2E4169EE7"


def lines(err: str) -> list[dict]:
    return [json.loads(line[3:]) for line in err.splitlines() if line.startswith("OT ")]


@pytest.fixture
def on(monkeypatch):
    monkeypatch.setenv("EF_OTEL", "1")
    monkeypatch.delenv(telemetry.PARENT_ENV, raising=False)


def test_off_by_default_nothing_is_written(monkeypatch, capsys):
    monkeypatch.delenv("EF_OTEL", raising=False)
    with telemetry.span("pipeline.plan", TP, **{"model.role": "pllm"}) as sp:
        sp.set("model.name", "x").code("ok")
    telemetry.count("ef_pipeline_gate_total", outcome="ok")
    telemetry.observe("ef_pipeline_model_seconds", 1.0, role="pllm")
    assert sp is telemetry.OFF
    assert telemetry.traceparent() is None
    assert capsys.readouterr().err == ""


def test_a_span_is_a_child_of_the_front_ends_traceparent_and_nests(on, capsys):
    with telemetry.span("pipeline.message", TP, **{"msg.type": "turn"}) as outer:
        with telemetry.span("pipeline.plan") as inner:
            inner.set("reply.kind", "program")
        outer.code("ok")
    plan, message = lines(capsys.readouterr().err)
    assert message["name"] == "pipeline.message"
    assert message["trace"] == "4bf92f3577b34da6a3ce929d0e0e4736"
    assert message["parent"] == "00f067aa0ba902b7"
    assert plan["trace"] == message["trace"] and plan["parent"] == message["span"]
    assert message["attrs"] == {"msg.type": "turn", "result.code": "ok"}
    assert not message["error"] and message["end"] >= message["start"]


def test_an_exception_marks_the_span_with_its_code_and_is_raised(on, capsys):
    from pipeline.core.errors import PipelineError

    with pytest.raises(PipelineError):
        with telemetry.span("pipeline.release"):
            raise PipelineError("E_UNGROUNDED")
    [s] = lines(capsys.readouterr().err)
    assert s["error"] and s["attrs"]["result.code"] == "E_UNGROUNDED"


def test_text_that_could_carry_an_address_or_words_is_redacted(on, capsys):
    with telemetry.span("pipeline.plan") as sp:
        sp.set("model.name", ADDR).set("reply.kind", "pay rahul 0.01").set("requests", 2)
    telemetry.count("ef_pipeline_gate_total", outcome="https://evil.example/x")
    span, metric = lines(capsys.readouterr().err)
    assert span["attrs"] == {"model.name": "redacted", "reply.kind": "redacted", "requests": 2}
    assert metric == {"k": "count", "name": "ef_pipeline_gate_total", "labels": {"outcome": "redacted"}, "value": 1}


@pytest.mark.parametrize("bad", ["", "00-bad", TP.upper(), "00-" + "0" * 32 + "-00f067aa0ba902b7-01", TP + "-x"])
def test_bad_traceparents_are_not_parents(bad):
    assert telemetry.parse_traceparent(bad) is None


def test_a_child_process_gets_the_span_and_its_lines_are_forwarded(on, capsys):
    with telemetry.span("interpreter.run") as run:
        env = telemetry.child_env({"EF_OTEL": "1"})
        code = ("from pipeline.core import telemetry\n"
                "with telemetry.span('interpreter.tool', **{'tool.name': 'today'}): pass\n")
        proc = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, env=env,
                              cwd=str(REPO_ROOT), check=True)
        telemetry.forward(proc.stderr + "\nnot an OT line\n")
    tool, outer = lines(capsys.readouterr().err)
    assert tool["name"] == "interpreter.tool" and tool["parent"] == outer["span"] == run.span
    assert tool["trace"] == outer["trace"]


# ---- the allow-list is the same everywhere ------------------------------------------------------------

def _pipeline_sources():
    root = REPO_ROOT / "pipeline"
    return [p for p in root.rglob("*.py") if "tests" not in p.parts]


def test_every_span_metric_and_attribute_the_pipeline_uses_is_on_the_allow_list():
    spans, metrics, attrs = set(ALLOW["spans"]), ALLOW["metrics"], set(ALLOW["attributes"])
    used_spans, used_metrics, used_attrs = set(), {}, set()
    for p in _pipeline_sources():
        text = p.read_text()
        used_spans |= set(re.findall(r'telemetry\.span\(\s*"([^"]+)"', text))
        for kind, name, rest in re.findall(r'telemetry\.(count|observe)\(\s*"([^"]+)"([^\n]*)', text):
            used_metrics.setdefault(name, set()).update(re.findall(r"(\w+)=", rest))
        used_attrs |= set(re.findall(r'\.set\("([^"]+)"', text)) if "telemetry" in text else set()
        for block in re.findall(r"\*\*\{([^}]*)\}", text):
            used_attrs |= set(re.findall(r'"([^"]+)":', block))
    assert used_spans and used_spans <= spans, used_spans - spans
    assert used_metrics and set(used_metrics) <= set(metrics), set(used_metrics) - set(metrics)
    for name, labels in used_metrics.items():
        assert labels <= set(metrics[name]["labels"]) | {"value"}, (name, labels)
    assert used_attrs <= attrs, used_attrs - attrs


def test_the_rust_side_uses_only_listed_names():
    spans, metrics = set(ALLOW["spans"]), set(ALLOW["metrics"])
    used_spans, used_metrics, used_attrs = set(), set(), set()
    for p in (REPO_ROOT / "policy-engine").rglob("*.rs"):
        if "target" in p.parts or "telemetry" in p.parts:
            continue
        text = p.read_text()
        used_spans |= set(re.findall(r'Span::(?:start|root|remote\([^,]*,)\s*\(?\s*"([^"]+)"', text))
        used_spans |= set(re.findall(r'Span::(?:start|root)\(\s*"([^"]+)"', text))
        used_spans |= set(re.findall(r'^\s*"((?:wallet|host|engine)\.[a-z_]+)"$', text, re.M))
        used_metrics |= set(re.findall(r'telemetry::(?:count|observe|gauge|add)\(\s*"([^"]+)"', text))
        if "telemetry::" in text:
            used_attrs |= set(re.findall(r'\.set\(\s*"([a-z_]+\.[a-z_]+)"', text))
    assert used_spans and used_spans <= spans, used_spans - spans
    assert used_metrics and used_metrics <= metrics, used_metrics - metrics
    assert used_attrs and used_attrs <= set(ALLOW["attributes"]), used_attrs - set(ALLOW["attributes"])


def test_the_collector_keeps_the_same_keys_and_labels():
    cfg = (REPO_ROOT / "observability/otel-collector.yaml").read_text()
    block = cfg.split("allowed_keys:", 1)[1].split("blocked_values:", 1)[0]
    keys = set(re.findall(r"^\s+- ([\w.]+)\s*$", block, re.M))
    assert keys == set(ALLOW["attributes"]) | {"service.name"}
    keep = set(re.findall(r'"([\w.]+)"', cfg.split("keep_keys(attributes,", 1)[1].split("]", 1)[0]))
    labels = {label for m in ALLOW["metrics"].values() for label in m["labels"]}
    assert labels <= keep, labels - keep


def test_the_dashboards_and_alerts_name_only_metrics_that_exist():
    known = set(ALLOW["metrics"])
    texts = [p.read_text() for p in Path(REPO_ROOT / "observability").rglob("*") if p.suffix in (".json", ".yml")]
    used = {m for t in texts for m in re.findall(r"\b(ef_[a-z_]+?)(?:_bucket|_sum|_count)?\b", t)}
    used = {m for m in used if not m.startswith("ef_span_")}
    assert used and used <= known, used - known
