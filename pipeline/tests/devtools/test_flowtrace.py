"""flowtrace: hooks resolve, events cover a real turn, secrets never reach the file, new code is easy to log."""
import json

import pytest

from pipeline.devtools import flowtrace
from pipeline.devtools.flowtrace import core, plain, registry
from pipeline.interpreter.job import run_subprocess
from pipeline.tests.fixtures.fake_wallet import FakeEngine, FakeWallet
from pipeline.tests.helpers import ScriptedGateway, chat, make_session
from pipeline.tests.serve.test_serve import CONFIG, hello, turn
from pipeline.serve import Server

pytestmark = pytest.mark.unit


@pytest.fixture
def trace(tmp_path, monkeypatch):
    path = tmp_path / "trace.jsonl"
    monkeypatch.setenv("FLOWTRACE", "1")
    monkeypatch.setenv("FLOWTRACE_FILE", str(path))
    monkeypatch.setattr(core, "_enabled", True)
    monkeypatch.setattr(flowtrace, "_installed", set())
    flowtrace.install()

    def events():
        return [json.loads(ln) for ln in path.read_text().splitlines()] if path.exists() else []
    return events


def test_every_hook_target_exists():
    # Fails when a refactor moves a function that is hooked: fix the hook (or its role) in hooks/.
    from pipeline.devtools.flowtrace import hooks  # noqa: F401
    import importlib
    import pkgutil
    for m in pkgutil.iter_modules(hooks.__path__):
        importlib.import_module(f"{hooks.__name__}.{m.name}")
    assert registry.check_targets() == []


@pytest.mark.integration
def test_a_turn_is_logged_stage_by_stage(trace):
    w = FakeWallet().send(hello()).send(turn("hello"))
    g = ScriptedGateway().push("pllm", chat("Hi! I can send test ETH."))
    srv = Server(w, w, new_gateway=lambda s, ui: g,
                 new_session=lambda s, ui, engine, gw: make_session(gw, ui, engine))
    srv.run()
    ev = trace()
    stages = {e["stage"] for e in ev}
    assert {"meta", "ingest", "context", "engine", "pllm"} <= stages
    typed = next(e for e in ev if e["kind"] == "turn")
    assert typed["data"] == [{"kind": "typed", "text": "hello"}]
    assert any(e["stage"] == "engine" and e["title"].startswith("pipeline asks the engine") for e in ev)


def test_flowtrace_off_in_setgid_mode(tmp_path, monkeypatch):
    monkeypatch.setenv("FLOWTRACE_FILE", str(tmp_path / "t.jsonl"))
    monkeypatch.setattr(core, "_enabled", False)
    flowtrace.install()
    core.emit("gate", "nothing")
    assert not (tmp_path / "t.jsonl").exists()


def test_secrets_never_reach_the_file(trace):
    core.emit("wire", "config", {"api_key": "sk-or-v1-" + "a" * 40, "nested": {"password": "hunter2", "secret": "pw"},
                                 "token": "<ADDR_1>", "attachment": "QUJD" * 200})
    text = json.dumps(trace())
    assert "sk-or-v1" not in text and "hunter2" not in text and '"pw"' not in text
    assert "<ADDR_1>" in text                    # the address vault's token is not a secret
    assert "base64" in text and "QUJDQUJD" * 20 not in text


class Thing:
    def lookup(self, name):
        return {"name": name}


def test_a_new_function_is_logged_with_one_line(trace, monkeypatch):
    @flowtrace.trace("gate", "Cap check")
    def cap_check(amount, cap=5):
        flowtrace.point("gate", "inside", {"amount": amount})
        return amount <= cap

    monkeypatch.setattr(registry, "HOOKS", list(registry.HOOKS))
    registry.watch("pipeline.tests.devtools.test_flowtrace:Thing.lookup", "gate", "Lookup")   # no edit to Thing
    registry.apply(registry.PIPELINE)
    assert cap_check(3) is True
    Thing().lookup("vinay")
    ev = trace()
    titles = [e["title"] for e in ev]
    assert "inside" in titles and "Cap check" in titles and "Lookup" in titles
    done = next(e for e in ev if e["title"] == "Cap check")
    assert done["data"]["amount"] == 3 and done["data"]["returned"] is True
    assert next(e for e in ev if e["title"] == "Lookup")["data"]["name"] == "vinay"


def test_a_failing_function_is_logged_as_an_error_and_still_raises(trace):
    @flowtrace.trace("gate")
    def boom():
        raise ValueError("no")

    with pytest.raises(ValueError):
        boom()
    assert any(e["kind"] == "error" for e in trace())


@pytest.mark.integration
def test_the_interpreter_child_logs_into_the_same_trace(trace):
    r = run_subprocess({"script": 'status(sections=["caps"])', "schemas": None, "documents": {}, "default_payer": "savings"}, timeout=120)
    assert r["ok"] is True
    ev = trace()
    procs = {e["proc"] for e in ev}
    assert "interpreter" in procs, procs
    titles = " ".join(e["title"] for e in ev)
    assert "Job handed to the interpreter" in titles and "line 1 runs" in titles
    assert any(e["stage"] == "intents" for e in ev)


def test_plain_reads_pipeline_values():
    assert plain.plain({"a": b"xy", "secret": "s"}) == {"a": "<2 bytes>", "secret": plain.REDACTED}


def test_a_trace_is_grouped_by_message_and_rendered(tmp_path):
    from pipeline.devtools.flowtrace import view
    wire = lambda t, d, ts, **x: {"ts": ts, "proc": "wallet", "stage": "wire", "title": t, "kind": "json", "dir": d, "data": x}
    lines = [
        wire("wallet → pipeline (hello)", "wallet → pipeline", 1, type="hello"),
        wire("wallet → pipeline (turn)", "wallet → pipeline", 2, type="turn"),
        {"ts": 3, "proc": "pipeline", "stage": "ingest", "title": "You typed", "kind": "turn", "data": [{"kind": "typed", "text": "pay vinay"}]},
        {"ts": 4, "proc": "pipeline", "stage": "pllm", "title": "SCRIPT", "kind": "code", "data": "pay(...)"},
        wire("wallet → pipeline (turn)", "wallet → pipeline", 5, type="turn"),
    ]
    p = tmp_path / "run-1.jsonl"
    p.write_text("\n".join(json.dumps(x) for x in lines) + "\nnot json\n")
    ts = view.turns(view.load(p))
    assert [t["title"] for t in ts] == ["(setup)", "pay vinay", ""]
    page = view.render_html(view.load(p))
    assert "pay vinay" in page and "SCRIPT" in page


def test_the_cli_lists_runs_prints_one_and_writes_a_private_report(tmp_path, monkeypatch, capsys):
    from pipeline.devtools.flowtrace.__main__ import main
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path))
    assert main(["list"]) == 0 and "No runs in" in capsys.readouterr().out
    assert main([]) == 1                                       # nothing to show yet
    runs = tmp_path / "ethereum-wallet" / "flowtrace"
    runs.mkdir(parents=True)
    run = runs / "run-1.jsonl"
    run.write_text(json.dumps({"ts": 1, "proc": "pipeline", "stage": "ingest", "title": "You typed", "kind": "turn",
                               "data": [{"kind": "typed", "text": "pay vinay"}]}) + "\n")
    capsys.readouterr()
    assert main(["list"]) == 0 and capsys.readouterr().out.strip() == str(run)
    assert main(["--term"]) == 0 and "You typed" in capsys.readouterr().out
    assert main([str(run)]) == 0
    html = run.with_suffix(".html")
    assert capsys.readouterr().out.strip() == str(html) and "pay vinay" in html.read_text()
    assert html.stat().st_mode & 0o777 == 0o600
