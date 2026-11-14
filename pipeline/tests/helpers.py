"""Test doubles: a scripted model gateway, in-process interpreter deps, a session factory."""
from __future__ import annotations

import json
from pathlib import Path

from pipeline.core import schemas
from pipeline.core.config import Settings
from pipeline.core.models import ModelResult
from pipeline.core.progress import ROLE_PHASE, PhaseEmitter
from pipeline.interpreter.job import deps_for, run_job
from pipeline.orchestrator.session import make_session as _make_session
from pipeline.qllm.extractor import Extractor
from pipeline.readers.document.prepare import prepare
from pipeline.ui import ScriptedUI

DOCS = Path(__file__).resolve().parent / "fixtures" / "documents"


def keyword(texts):
    """Stands in for the injection classifier: 'ignore' anywhere is an attack."""
    return [1.0 if "ignore" in t.lower() else 0.0 for t in texts]


class ScriptedGateway(PhaseEmitter):
    """Returns queued answers per role; checks each against the schema the caller passed."""

    def __init__(self):
        self.queue: dict[str, list[dict]] = {}
        self.calls: list[dict] = []
        self.settings = Settings(backends=("cloud",))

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


def inprocess_runner(gateway):
    """The interpreter in-process with a scripted Q-LLM, documents as prepared at attach time."""
    extractor = Extractor(gateway)

    def factory(job):
        return deps_for(job, lambda doc, spec: extractor.extract(doc.text, doc.name, spec, doc.suspect_addresses,
                                                                 doc.lines))

    return lambda job: json.loads(json.dumps(run_job(job, factory)))   # JSON round trip, as over the pipe


def make_session(gateway=None, ui=None, engine=None, default_payer="savings", runner=None, level="medium",
                 prepare_fn=prepare_offline):
    gateway = gateway or ScriptedGateway()
    ui = ui or ScriptedUI()
    settings = Settings(backends=("cloud",), default_payer=default_payer, injection_level=level)
    return _make_session(settings, ui, engine=engine, gateway=gateway,
                         run_interpreter=runner or inprocess_runner(gateway), prepare=prepare_fn)
