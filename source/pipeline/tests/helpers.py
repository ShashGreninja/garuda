"""Test doubles: a scripted model gateway, in-process interpreter deps, a session factory."""
from __future__ import annotations

import json
from pathlib import Path

import pytest

from pipeline.core import schemas
from pipeline.core.config import Settings
from pipeline.core.models import ModelResult
from pipeline.core.progress import ROLE_PHASE, PhaseEmitter
from pipeline.injection.download import model_present
from pipeline.interpreter.job import deps_for, run_job
from pipeline.orchestrator.session import make_session as _make_session
from pipeline.qllm.extractor import Extractor
from pipeline.core.doc_contract import DocLine, DocMessage, LineTag
from pipeline.readers.document.prepare import prepare
from pipeline.readers.paste.prepare import paste_lines
from pipeline.ui import ScriptedUI

DOCS = Path(__file__).resolve().parent / "fixtures" / "documents"
needs_model = pytest.mark.skipif(not model_present(), reason="the injection model isn't downloaded "
                                 "(uv run python -m pipeline.injection.download, or set INJECTION_MODEL_DIR)")


def _web_model_present() -> bool:
    from pipeline.injection.model_dir import WEB_MODEL_DIR
    from pipeline.injection.web_download import NEEDED
    return all((WEB_MODEL_DIR / n).is_file() for n in NEEDED)


needs_web_model = pytest.mark.skipif(not _web_model_present(), reason="the web model isn't downloaded "
                                     "(uv run python -m pipeline.injection.web_download, or set WEB_INJECTION_MODEL_DIR)")


class ScriptedGateway(PhaseEmitter):
    """Returns queued answers per role; checks each against the schema the caller passed."""

    def __init__(self):
        self.queue: dict[str, list[dict]] = {}
        self.calls: list[dict] = []
        self.settings = Settings()

    def push(self, role: str, data: dict) -> "ScriptedGateway":
        self.queue.setdefault(role, []).append(data)
        return self

    def invoke_json(self, role, system, messages, schema, masker=None, cloud_allowed=True):
        with self.phase(ROLE_PHASE.get(role)):
            self.calls.append({"role": role, "system": system, "messages": [m.content for m in messages]})
            if not self.queue.get(role):
                raise AssertionError(f"no scripted answer for {role}")
            data = self.queue[role].pop(0)
            problems = schemas.errors(schema, data)
            assert not problems, problems
            return ModelResult(data, "cloud", "scripted")


def chat(reply: str) -> dict:
    return {"kind": "chat", "reply": reply, "script": None, "schemas": None}


def program(script: str, schemas_: dict | None = None, reply: str = "doing it") -> dict:
    return {"kind": "program", "reply": reply, "script": script, "schemas": schemas_}


def records(*rows: dict) -> dict:
    return {"records": list(rows)}


def keyword_scorer(texts):
    """Stands in for the injection model in classifier.classify_lines: 'ignore' = an attack."""
    return [1.0 if "ignore" in t.lower() else 0.0 for t in texts]


def prepare_offline(path, level, scorer=keyword_scorer):
    """Document preparation in-process, with the keyword scorer (no model, no subprocess)."""
    return prepare(path, level, scorer=scorer)


class KeywordWorker:
    """Stands in for the web model's worker (D106): the keyword scorer through the document
    classifier's chunking, as a WebVerdict with the document model's M cutoff (0.4)."""

    def __init__(self, scorer=keyword_scorer):
        self.scorer = scorer
        self.calls: list[list[str]] = []

    def verdict(self, texts):
        from pipeline.injection.classifier import classify_lines
        from pipeline.injection.web_model import WebVerdict
        self.calls.append(list(texts))
        v = classify_lines(list(texts), self.scorer)
        return WebVerdict(flagged=v.flagged, chunk_scores=v.chunk_scores, whole_chunk=v.whole_chunk,
                          max_score=v.max_score, m_cutoff=0.4,
                          line_probs=[1.0 if i in v.flagged else 0.0 for i in range(len(texts))])


def fake_web(pages: dict[str, list[tuple[str, str]]]):
    """A read_web stand-in: url -> [(tag, text)] lines, returned as web_lines would (the session
    then asks its worker and runs the real decision). An unknown url can't be fetched."""
    from pipeline.readers.web.prepare import unavailable

    fetched: list[str] = []

    def read(url):
        fetched.append(url)
        host = url.split("/")[2]
        if url not in pages:
            return unavailable(host, "the site answered HTTP 404")
        lines = [DocLine(tag=LineTag(t), content=c, line=i + 1) for i, (t, c) in enumerate(pages[url])]
        msg = DocMessage(file=host, lines=lines, delta=0.1 if any(t != "verified" for t, _ in pages[url]) else 0.0)
        return json.loads(json.dumps({
            "ok": True, "stage": "lines", "name": host, "message": msg.model_dump(mode="json"),
            "classifier_input": [c for _, c in pages[url]],
            "extras": {"host": host, "url": url, "sha256": "ab" * 32, "homoglyphs": [], "homoglyph_report": [],
                       "notes": [], "hidden_reasons": {}, "title": ""}}))

    read.fetched = fetched
    return read


def inprocess_runner(gateway):
    """The interpreter in-process with a scripted Q-LLM, documents as prepared at attach time."""
    extractor = Extractor(gateway)

    def factory(job):
        return deps_for(job, lambda doc, spec: extractor.extract(doc.text, doc.name, spec, doc.suspect_addresses,
                                                                 doc.lines))

    return lambda job: json.loads(json.dumps(run_job(job, factory)))   # JSON round trip, as over the pipe


def make_session(gateway=None, ui=None, engine=None, default_payer="savings", runner=None, level="medium",
                 prepare_fn=prepare_offline, web=None, paste_fn=paste_lines, worker=None):
    gateway = gateway or ScriptedGateway()
    ui = ui or ScriptedUI()
    settings = Settings(default_payer=default_payer, injection_level=level)
    return _make_session(settings, ui, engine=engine, gateway=gateway,
                         run_interpreter=runner or inprocess_runner(gateway), prepare=prepare_fn,
                         read_web=web or fake_web({}), read_paste=paste_fn, web_worker=worker or KeywordWorker(),
                         ensure_browser=lambda say: None)
