"""Files that stay on this machine (pipeline D132): `--private`, and the one question before a
file's lines may go to a remote document model."""
import pytest
from pydantic import SecretStr

from pipeline.core.config import Endpoint, ModelRef, RoleModels, Settings
from pipeline.core.errors import PipelineError
from pipeline.interpreter import job as jobmod
from pipeline.interpreter.values import DocRef
from pipeline.orchestrator.session import REMOTE_ASK
from pipeline.readers.document.prepare import docref, for_job
from pipeline.tests.helpers import DOCS, make_session
from pipeline.ui import ScriptedUI

pytestmark = [pytest.mark.unit, pytest.mark.regression("pipeline D132")]

LOCAL = ModelRef("local", "reader")
REMOTE = ModelRef("remote", "big-reader", "cloud")
ENDPOINTS = {"cloud": Endpoint("https://example.invalid/v1", SecretStr("k"))}


def settings(primary, fallback=None, on_fail="off", **kw) -> Settings:
    return Settings(qllm=RoleModels(primary, fallback, on_fail), remote=ENDPOINTS, local_probe=False, **kw)


@pytest.mark.parametrize("s, remote, local", [
    (settings(LOCAL), False, LOCAL),
    (settings(REMOTE), True, None),
    (settings(REMOTE, LOCAL, "auto"), True, LOCAL),
    (settings(LOCAL, REMOTE, "off"), False, LOCAL),     # the remote fallback is never used
    (settings(LOCAL, REMOTE, "ask"), True, LOCAL),
])
def test_the_settings_say_whether_a_file_could_leave_and_who_reads_it_locally(s, remote, local):
    assert s.reader_may_go_remote() is remote
    got = s.local_reader()
    assert (got.qllm.primary if got else None) == local
    if got:
        assert got.qllm.fallback is None and got.qllm.on_fail == "off"


def test_maximum_privacy_keeps_a_local_reader_local():
    """Only remote models go through zkAPI (D127): a local document model still reads on this
    machine, and a remote one is remote whichever way it is reached."""
    zk = dict(inference_mode="zkapi", wallet_proxy_socket="/tmp/w.sock")
    local = settings(LOCAL, **zk)
    assert not local.reader_may_go_remote() and local.local_reader().qllm.primary == LOCAL
    remote = settings(REMOTE, LOCAL, "auto", **zk)
    assert remote.reader_may_go_remote() and remote.local_reader().qllm.primary == LOCAL
    assert not settings(REMOTE, **zk).local_reader()


def test_only_a_file_the_user_let_go_is_read_remotely():
    base = {"kind": "document", "file": "a.txt", "read": [{"line": 1, "text": "x"}]}
    assert docref("$doc1", base).local_only
    assert not docref("$doc1", {**base, "remote_ok": True}).local_only
    assert "remote_ok" in for_job({**base, "remote_ok": True})
    # Web pages and pastes are as before.
    assert not docref("$web1", {**base, "kind": "web"}).local_only


class Recorder:
    """Stands in for the Extractor: notes which settings' model read the file."""
    used: list = []

    def __init__(self, gateway):
        self.qllm = gateway.settings.qllm.primary

    def extract(self, *a, **k):
        Recorder.used.append(self.qllm)
        return []


def _read(monkeypatch, s: Settings, local_only: bool):
    import pipeline.qllm.extractor as ex
    monkeypatch.setattr(ex, "Extractor", Recorder)
    monkeypatch.setattr(Settings, "from_config", classmethod(lambda cls, cfg: s))
    Recorder.used = []
    deps = jobmod.real_deps({"config": {"x": 1}})
    doc = DocRef("$doc1", "a.txt", "x", local_only=local_only)
    deps.extract(doc, None)
    return Recorder.used


def test_a_local_only_file_is_read_by_the_local_model(monkeypatch):
    s = settings(REMOTE, LOCAL, "auto")
    assert _read(monkeypatch, s, local_only=True) == [LOCAL]
    assert _read(monkeypatch, s, local_only=False) == [REMOTE]


def test_a_local_only_file_with_no_local_model_is_not_read(monkeypatch):
    with pytest.raises(PipelineError) as e:
        _read(monkeypatch, settings(REMOTE), local_only=True)
    assert e.value.code == "E_DOCUMENT_LOCAL" and "a.txt" not in e.value.memory


def _attach(s: Settings, ui: ScriptedUI, private=False):
    session = make_session(ui=ui)
    session.settings = s
    handle = session.attach(DOCS / "invoice_clean.txt", private=private)
    return session.documents[handle]


def test_a_remote_reader_asks_once_per_file_and_no_keeps_it_here():
    ui = ScriptedUI(confirms=[False])
    doc = _attach(settings(REMOTE, LOCAL, "auto"), ui)
    [(question, lines)] = ui.asked
    assert question == REMOTE_ASK and lines == ["document model: remote:big-reader"]
    ui = ScriptedUI(confirms=[False])
    _attach(settings(REMOTE, inference_mode="zkapi", wallet_proxy_socket="/tmp/w.sock"), ui)
    assert ui.asked[0][1] == ["document model: zkAPI remote:big-reader"]
    assert doc["remote_ok"] is False and docref("$doc1", doc).local_only
    ui = ScriptedUI(confirms=[True])
    assert _attach(settings(REMOTE), ui)["remote_ok"] is True


def test_private_and_local_readers_ask_nothing():
    ui = ScriptedUI()
    doc = _attach(settings(REMOTE), ui, private=True)
    assert not ui.asked and docref("$doc1", doc).local_only
    doc = _attach(settings(LOCAL), ui)
    assert not ui.asked and "remote_ok" not in doc


def test_the_wire_takes_private_as_a_boolean_only(tmp_path, monkeypatch):
    from pipeline import serve

    calls = []

    class S:
        documents = {"$doc1": {"band": "proceed"}}

        def attach(self, path, name, private=False):
            calls.append(private)
            return "$doc1"

    monkeypatch.setenv("TMPDIR", str(tmp_path))
    f = tmp_path / "a.txt"
    f.write_text("x")
    child = serve.Server.__new__(serve.Server)
    child.session, child.sent = S(), []
    child.send = child.sent.append
    child.on_attach("1", {"id": "1", "path": str(f), "private": True})
    assert calls == [True] and child.sent[0]["handle"] == "$doc1"
    with pytest.raises(serve.BadMessage):
        child.on_attach("2", {"id": "2", "path": str(f), "private": "yes"})
