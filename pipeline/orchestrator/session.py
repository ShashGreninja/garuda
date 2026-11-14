"""Per-session objects that never enter the LangGraph state or a model prompt.

The vault (token -> address), the attached files, the engine connection and the
UI live here. The graph state holds only masked text and small outcomes.
"""
from __future__ import annotations

import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

from ..core.config import Settings
from ..core.errors import PipelineError
from ..core.models import ModelGateway
from ..core.security import secrets
from ..core.security.vault import Vault
from ..engine.client import EngineClient
from ..interpreter.job import run_subprocess
from ..pllm.planner import Planner, PlannerContext
from ..readers.document.decide import LEVELS
from ..readers.document.prepare import prepare_subprocess
from ..ui import UI

SUPPORTED_DOCS = {".pdf", ".docx", ".xlsx", ".png", ".jpg", ".jpeg", ".tif", ".tiff", ".webp",
                  ".txt", ".md", ".csv", ".tsv"}


@dataclass
class Session:
    settings: Settings
    gateway: ModelGateway
    planner: Planner
    ui: UI
    engine: EngineClient | None
    run_interpreter: Callable[[dict], dict]
    prepare: Callable[[Path, str], dict] = prepare_subprocess   # (path, level) -> prepared document
    level: str = "medium"                                       # injection safety level (DOCUMENT-SAFETY.md)
    vault: Vault = field(default_factory=Vault)
    documents: dict[str, dict] = field(default_factory=dict)    # handle -> prepared document
    user_texts: list[str] = field(default_factory=list)       # masked, for the gate's grounding checks
    requested_at: int = 0
    context: PlannerContext | None = None                     # this turn's engine context (names only)

    def ingest(self, raw: str) -> str | None:
        """Raw user text -> masked text, or raise. The raw text goes no further than this."""
        text = (raw or "").strip()
        if not text:
            return None
        if len(text) > self.settings.max_message_chars:
            raise PipelineError("E_TOO_LONG", length=len(text), limit=self.settings.max_message_chars)
        finding = secrets.scan(text)
        if finding is not None:
            raise PipelineError("E_SENSITIVE_INPUT", kind=finding.kind)
        masked = self.vault.mask(text)
        self.requested_at = int(time.time())
        self.user_texts = (self.user_texts + [masked])[-self.settings.memory_messages:]
        return masked

    def attach(self, path: str | Path) -> str:
        """Prepare a file now (extract, injection check, safety decision), show the report,
        ask when the decision says so, and keep only what may be read. Raises when the
        document is blocked or the user says no; then nothing from it is ever used."""
        p = Path(path).expanduser()
        if not p.is_file():
            raise PipelineError("E_DOCUMENT_BLOCKED", name=p.name, detail="the file doesn't exist")
        if p.suffix.lower() not in SUPPORTED_DOCS:
            raise PipelineError("E_DOCUMENT_BLOCKED", name=p.name, detail="this file type isn't supported")
        prepared = self.prepare(p.resolve(), self.level)
        if not prepared.get("ok"):
            raise PipelineError("E_DOCUMENT_BLOCKED", name=p.name, detail=_detail(prepared))
        band = prepared.get("band")
        if band in ("report", "ask", "block"):
            self.ui.show("Document safety report", prepared.get("report_text", ""))
        if band == "block":
            raise PipelineError("E_DOCUMENT_BLOCKED", name=p.name,
                                detail=f"its risk score {prepared['signals']['S']:.2f} is at the block level "
                                       f"for safety level {self.level}")
        if band == "ask" and not self.ui.confirm(
                "This document shows signs of prompt injection or hidden text. The lines above will not be "
                "read. Still proceed with the payment using the rest of it?", []):
            raise PipelineError("E_CANCELLED")
        handle = f"$doc{len(self.documents) + 1}"
        self.documents[handle] = prepared
        return handle

    def set_level(self, level: str) -> str:
        level = level.strip().lower()
        if level not in LEVELS:
            raise PipelineError("E_CONFIG", detail=f"safety level must be one of {', '.join(LEVELS)}")
        self.level = level
        return level

    def doc_types(self) -> dict[str, str]:
        return {h: Path(d.get("file", "")).suffix.lower() for h, d in self.documents.items()}


def _detail(prepared: dict) -> str:
    msg = prepared.get("message", "")
    return msg.split(": ", 1)[1].rsplit(". Nothing", 1)[0] if ": " in msg else "it could not be read"


def make_session(settings: Settings, ui: UI, progress=None, engine: EngineClient | None = None,
                 run_interpreter: Callable[[dict], dict] | None = None, gateway: ModelGateway | None = None,
                 prepare: Callable[[Path, str], dict] | None = None) -> Session:
    gateway = gateway or ModelGateway(settings)
    if progress is not None:
        gateway.progress = progress
    return Session(
        settings=settings, gateway=gateway, planner=Planner(gateway), ui=ui,
        engine=engine if engine is not None else EngineClient(settings.engine_socket, ui),
        run_interpreter=run_interpreter or (lambda job: run_subprocess(job, settings.interpreter_timeout)),
        prepare=prepare or prepare_subprocess, level=settings.injection_level,
    )


__all__ = ["SUPPORTED_DOCS", "Session", "make_session"]
