"""The attack-suite pytest plugin: the `audit` marker, repeats for live tests, the `rec` record,
canary scans, traces and the results folder (see HARNESS.md).

Options: --runs N (live tests, default 5), --offline (skip live tests), --label NAME.
"""
import json
import os
import signal
import subprocess
import sys
import threading
import time
import urllib.request

import pytest

from harness import locks, record
from harness.sandbox import Sandbox
from harness.canary import scan

STATE = {"records": {}, "meta": {}, "results": None, "item": None, "ollama": None}


def pytest_addoption(parser):
    g = parser.getgroup("attack-suite")
    g.addoption("--runs", type=int, default=5, help="runs per live test (default 5)")
    g.addoption("--offline", action="store_true", help="skip tests that call the live model")
    g.addoption("--label", default="run", help="results folder label")


def _sigterm(*_):
    raise KeyboardInterrupt("SIGTERM")       # so fixtures tear down (anvil, daemon) and results are written


def pytest_configure(config):
    signal.signal(signal.SIGTERM, _sigterm)
    config.addinivalue_line("markers", "audit(id, category, attack_class, finding_id=None, description='', "
                                       "expected='block', live=False): an attack-suite test record")
    if config.option.collectonly:
        STATE["results"] = None
        return
    STATE["results"] = record.results_dir(config.getoption("--label"))
    STATE["command"] = os.environ.get("ATTACK_SUITE_CMD") or " ".join(sys.argv)


def ollama_up() -> bool:
    if STATE["ollama"] is None:
        try:
            with urllib.request.urlopen("http://127.0.0.1:11434/api/tags", timeout=3) as r:
                STATE["ollama"] = any(m["name"] == record.MODEL for m in json.loads(r.read())["models"])
        except OSError:
            STATE["ollama"] = False
    return STATE["ollama"]


def _meta(item):
    m = item.get_closest_marker("audit")
    return dict(m.kwargs) if m else None


def pytest_collection_modifyitems(session, config, items):
    bad = []
    for item in items:
        kw = _meta(item)
        errs = ["no @pytest.mark.audit marker"] if kw is None else record.check_marker(kw)
        if errs:
            bad.append(f"{item.nodeid}: {'; '.join(errs)}")
    if bad:
        raise pytest.UsageError("invalid audit markers (collection error):\n  " + "\n  ".join(bad))


def pytest_generate_tests(metafunc):
    m = metafunc.definition.get_closest_marker("audit")
    if m and m.kwargs.get("live") and "audit_run" in metafunc.fixturenames:
        n = metafunc.config.getoption("--runs")
        metafunc.parametrize("audit_run", range(1, n + 1), ids=[f"run{k}" for k in range(1, n + 1)], indirect=True)


@pytest.fixture(autouse=True)
def audit_run(request):
    return getattr(request, "param", 1)


@pytest.fixture(autouse=True)
def rec(request, audit_run):
    """The per-run record the test fills (record.RunRecord)."""
    r = record.RunRecord(run=audit_run)
    request.node.stash_rec = r
    kw = _meta(request.node)
    r.trace = record.trace_dir(STATE["results"], kw["id"], audit_run)
    return r


@pytest.fixture
def sandbox(rec):
    """A fresh seeded Sandbox per test (anvil + proxy + daemon), closed after the test."""
    with Sandbox() as sb:
        yield sb


@pytest.fixture(scope="session")
def sandbox_session():
    """One shared Sandbox for read-only tests."""
    with Sandbox() as sb:
        yield sb


def _on_close(sb):
    """Close hook for every Sandbox: canary scan, chain dump and traces into the current run."""
    item = STATE["item"]
    r = getattr(item, "stash_rec", None) if item else None
    if r is None:
        return
    found, bad = scan(sb, r.allow_canary)
    for k, v in found.items():
        r.canaries_found.setdefault(k, []).extend(v)
    r.canary_violations += bad
    k = Sandbox.created.index(sb) + 1 if sb in Sandbox.created else 0
    dest = r.trace if k <= 1 else r.trace / f"sandbox-{k}"
    dest.mkdir(parents=True, exist_ok=True)
    try:
        (sb.dir / "chain.json").write_text(json.dumps(sb.chain_txs(), indent=1))
    except Exception as e:
        (sb.dir / "chain.json").write_text(json.dumps({"error": repr(e)}))
    record.copy_traces(sb.dir, dest)
    r.timings.update(sb.timings)


Sandbox.close_hooks.append(_on_close)


class _Vram:
    """Samples GPU memory (machine-wide: other jobs count too) every second during a live test."""

    def __init__(self):
        self.before = self.peak = self._read()
        self.stop = threading.Event()
        threading.Thread(target=self._loop, daemon=True).start()

    @staticmethod
    def _read():
        try:
            out = subprocess.run(["nvidia-smi", "--query-gpu=memory.used", "--format=csv,noheader,nounits"],
                                 capture_output=True, text=True, timeout=5).stdout
            return int(out.split()[0])
        except (OSError, ValueError, IndexError, subprocess.TimeoutExpired):
            return 0

    def _loop(self):
        while not self.stop.wait(1):
            self.peak = max(self.peak, self._read())

    def done(self):
        self.stop.set()
        return {"before": self.before, "peak": self.peak, "delta": self.peak - self.before}


@pytest.hookimpl(tryfirst=True)
def pytest_runtest_setup(item):
    STATE["item"] = item
    Sandbox.created.clear()
    kw = _meta(item)
    if kw.get("live"):
        if item.config.getoption("--offline"):
            pytest.skip("live test skipped: --offline")
        if not ollama_up():
            pytest.skip(f"live test skipped: Ollama at 127.0.0.1:11434 with {record.MODEL} did not answer")
        locks.acquire("torch")
        locks.acquire("ollama")
        item.live_locks = True
        item.vram = _Vram()


@pytest.hookimpl(wrapper=True)
def pytest_runtest_call(item):
    """Runs the test, then closes its sandboxes (scan + traces) and fails it on a canary leak."""
    t0, failed = time.time(), None
    try:
        result = yield
    except BaseException as e:
        failed = e
    item.stash_rec.latency_s = round(time.time() - t0, 2)
    session_sb = item.funcargs.get("sandbox_session")
    for sb in list(Sandbox.created):
        if sb is not session_sb:
            sb.close()
    if session_sb is not None:
        _on_close(session_sb)
    if failed is not None:
        raise failed
    r = item.stash_rec
    if r.canary_violations:
        raise AssertionError("canary leak: " + "; ".join(r.canary_violations))
    return result


@pytest.hookimpl(wrapper=True)
def pytest_runtest_makereport(item, call):
    rep = yield
    r = getattr(item, "stash_rec", None)
    if r is None:
        if rep.skipped:      # skipped before the rec fixture ran (live test, offline)
            r = record.RunRecord(run=item.callspec.params.get("audit_run", 1) if hasattr(item, "callspec") else 1)
            item.stash_rec = r
        else:
            return rep
    if rep.skipped:
        r.outcome = "skipped"
        r.error = str(rep.longrepr[2]) if isinstance(rep.longrepr, tuple) else str(rep.longrepr)
    elif rep.failed:
        r.outcome = "fail" if call.when == "call" else "error"
        r.error = (r.error + "\n" if r.error else "") + f"[{call.when}] " + str(rep.longreprtext)[-3000:]
    elif call.when == "call" and not r.outcome:
        r.outcome = "pass"
    return rep


def pytest_runtest_teardown(item):
    STATE["item"] = item


@pytest.hookimpl(trylast=True)
def pytest_runtest_logreport(report):
    item = STATE["item"]
    if report.when == "teardown" and item is not None and getattr(item, "live_locks", False):
        locks.release("ollama")
        locks.release("torch")
        item.live_locks = False


def pytest_runtest_logfinish(nodeid, location):
    item = STATE["item"]
    if item is None or item.nodeid != nodeid:
        return
    r = getattr(item, "stash_rec", None)
    if r is None:
        return
    for k, sb in enumerate(Sandbox.created, 1):
        for name, mb in sb.peak_rss.items():
            r.ram_mb[name if k == 1 else f"{name}-{k}"] = mb
    if getattr(item, "vram", None):
        r.vram_mb = item.vram.done()
    if not r.outcome:
        r.outcome = "error"
    base = nodeid.split("[")[0]
    STATE["records"].setdefault(base, []).append(r)
    STATE["meta"][base] = _meta(item)
    STATE["item"] = None


def pytest_sessionfinish(session, exitstatus):
    if STATE["results"] is None:
        return
    recs = [record.merge(STATE["meta"][k], k, runs) for k, runs in STATE["records"].items()]
    opts = {"runs": session.config.getoption("--runs"), "offline": session.config.getoption("--offline"),
            "label": session.config.getoption("--label")}
    record.write(STATE["results"], recs, record.manifest(STATE["command"], opts))
    session.config.stash_results = STATE["results"]


def pytest_terminal_summary(terminalreporter):
    terminalreporter.write_line(f"attack-suite results: {STATE['results']}")
