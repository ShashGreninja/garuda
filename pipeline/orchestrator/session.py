"""Per-session objects that never enter the LangGraph state or a model prompt.

The vault (token -> address), the attached files, web pages and pastes, the engine
reads (through the wallet) and the UI live here. The graph state holds only masked text and small outcomes.

Documents, web pages and pastes are all checked as soon as they come in (a document when
it is attached; a web page or paste when the message holding it is sent): extract ->
injection classifier -> safety decision (readers/document/decide.py, one formula and one
safety level for all three). The user sees the report, is asked when the decision says
"ask", and a blocked source is never kept. Only the readable lines are kept, under a
handle ($docN, $webN, $pasteN); the Q-LLM reads them only when the P-LLM's program asks.

Two classifiers (D106): documents use the document model inside their reader child; web pages
and pastes use the web model, which stays loaded in one worker child (injection/web_worker.py):
their reader child returns only the lines, and the session asks the worker for the verdict.
"""
from __future__ import annotations

import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

from ..core import telemetry
from ..core.config import Settings
from ..core.errors import PipelineError
from ..core.models import ModelGateway
from ..core.security import secrets
from ..core.security.vault import Vault
from ..engine.client import EngineClient
from ..gate.release import Released
from ..interpreter.job import run_subprocess
from ..pllm.planner import Planner, PlannerContext
from ..readers.document.decide import FILTERING_LABELS, LEVELS
from ..readers.document.prepare import prepare_subprocess, run_reader
from ..readers.paste.terminal import Segment
from ..ui import UI
from .intake import split_input

SUPPORTED_DOCS = {".pdf", ".docx", ".xlsx", ".png", ".jpg", ".jpeg", ".tif", ".tiff", ".webp",
                  ".txt", ".md", ".csv", ".tsv"}
WEB_TIMEOUT = 180.0
PASTE_TIMEOUT = 300.0
ASK = ("This {what} shows signs of prompt injection or hidden text. The lines above will not be read. "
       "Still proceed with the payment using the rest of it?")
# Asked once per file when the document model could be off this machine (D132).
REMOTE_ASK = ("Your document model runs off this machine. Send this file's readable lines to it when a "
              "request uses them? No keeps the file here: only a local model will read it.")


def read_web_subprocess(url: str) -> dict:
    """Fetch, browser check and lines of one page in `python -m pipeline.readers.web` (web_lines)."""
    from urllib.parse import urlsplit
    return run_reader("pipeline.readers.web", {"url": url}, urlsplit(url).hostname or url, WEB_TIMEOUT,
                      "the web reader")


def read_paste_subprocess(text: str, handle: str) -> dict:
    """The lines of one paste in `python -m pipeline.readers.paste` (paste_lines)."""
    return run_reader("pipeline.readers.paste", {"text": text, "handle": handle}, f"pasted text {handle}",
                      PASTE_TIMEOUT, "the paste reader")


def _ensure_browser(say: Callable[[str], None]) -> None:
    from ..readers.web.browser import ensure_installed
    ensure_installed(echo=say)


@dataclass
class Session:
    settings: Settings
    gateway: ModelGateway
    planner: Planner
    ui: UI
    engine: EngineClient | None
    run_interpreter: Callable[[dict], dict]
    prepare: Callable[[Path, str], dict] = prepare_subprocess                 # (path, level) -> prepared document
    read_web: Callable[[str], dict] = read_web_subprocess               # url -> a page's lines (web_lines)
    read_paste: Callable[[str, str], dict] = read_paste_subprocess      # (text, handle) -> a paste's lines
    web_worker: object | None = None        # the web and paste model's worker (D104, D106): verdict(texts); lazy
    ensure_browser: Callable[[Callable[[str], None]], None] = _ensure_browser
    level: str = "medium"                                       # injection safety level (DOCUMENT-SAFETY.md)
    vault: Vault = field(default_factory=Vault)
    documents: dict[str, dict] = field(default_factory=dict)    # handle -> prepared document / page / paste
    unusable: dict[str, dict] = field(default_factory=dict)     # $webN -> {code, name, detail}: not readable
    urls: dict[str, str] = field(default_factory=dict)          # normalised URL -> $webN
    sources: dict[str, str] = field(default_factory=dict)       # $webN -> the address as typed (meta 105)
    user_texts: list[str] = field(default_factory=list)       # masked, for the gate's grounding checks
    requested_at: int = 0
    context: PlannerContext | None = None                     # this turn's engine context (names only)
    released: Released | None = None                          # this turn's gate result, for serve.py's reply
    otel_parent: str | None = None                            # this turn's span, for the graph's nodes (telemetry)
    notes: list[str] = field(default_factory=list)            # engine answers (`note`) for the next turn's memory
    config: dict | None = None                                # the wallet's model settings (PIPELINE-STDIO section 5)
    _browser_ready: bool = False
    _pastes: int = 0
    _attached: int = 0

    def clear_conversation(self) -> None:
        """Forget earlier turns and their inline sources. Keep explicitly attached documents."""
        self.user_texts.clear()
        self.notes.clear()
        self.vault.entries.clear()
        self.requested_at = 0
        self.context = None
        self.released = None
        self.otel_parent = None
        self.urls.clear()
        self.sources.clear()
        self.unusable.clear()
        self.documents = {handle: doc for handle, doc in self.documents.items() if handle.startswith("$doc")}

    def remove_documents(self, handle: str | None = None) -> None:
        """Detach explicitly attached files, or only `handle`, while retaining sources in
        conversation turns. Handles are never reused, so the other files keep theirs."""
        self.documents = {h: doc for h, doc in self.documents.items()
                          if not (h == handle if handle else h.startswith("$doc"))}

    def ingest(self, raw: str | list[Segment]) -> str | None:
        """Raw user input -> masked text, or raise. The raw text goes no further than this.

        `raw` is the typed text, or segments (typed / pasted) from the terminal or a frontend.
        Pastes and web pages in it are checked here, before any model sees the message."""
        segments = [Segment("typed", raw)] if isinstance(raw, str) else list(raw)
        if not any(s.text.strip() for s in segments):
            return None
        earlier = [self.vault.unmask(t) for t in self.user_texts]
        intake = split_input(segments, earlier, paste_no=self._pastes, web_no=len(self.urls), known_urls=self.urls)
        text = intake.text.strip()
        if not text:
            return None
        if len(text) > self.settings.max_message_chars:
            raise PipelineError("E_TOO_LONG", length=len(text), limit=self.settings.max_message_chars)
        # The web addresses too: intake swapped them for $webN, so a key in one isn't in `text`.
        for chunk in [text] + [p for _, p in intake.pastes] + list(intake.sources.values()):
            finding = secrets.scan(chunk)
            if finding is not None:
                raise PipelineError("E_SENSITIVE_INPUT", kind=finding.kind, hint=secrets.hint(chunk))
        for handle, paste in intake.pastes:
            self._pastes += 1
            lines = sum(1 for ln in paste.splitlines() if ln.strip())
            self.ui.say(f"Checking the pasted text ({lines} line{'s' * (lines != 1)}) as {handle} …")
            prepared = self._checked("paste", self.read_paste(paste, handle))
            if not prepared.get("ok"):
                raise PipelineError("E_DOCUMENT_BLOCKED", name="the pasted text", detail=_detail(prepared))
            self._admit(handle, prepared, "pasted text", "Pasted text safety report", "the pasted text")
        for handle, found in intake.urls:
            self.urls[found.url] = handle
            self._read_web(handle, found)
        self.sources.update(intake.sources)
        masked = self.vault.mask(text)
        self.requested_at = int(time.time())
        self.user_texts = (self.user_texts + [masked])[-self.settings.memory_messages:]
        return masked

    def _read_web(self, handle: str, found) -> None:
        """Fetch and check one web page now. A page that can't be used doesn't stop the message:
        its handle is marked unusable, and a program that reads it stops with the reason."""
        shown = found.shown if found.shown == found.host else f"{found.shown} (its real address is {found.host})"
        try:
            if not self._browser_ready:
                self.ensure_browser(self.ui.say)
                self._browser_ready = True
        except Exception as exc:  # noqa: BLE001 - BrowserUnavailable, a failed download, a timeout
            detail = str(exc) if exc.__class__.__name__ == "BrowserUnavailable" else "the browser check isn't available"
            self._unusable(handle, "E_WEB_UNAVAILABLE", found.host, detail)
            return
        self.ui.say(f"Reading {shown} as {handle} …")
        prepared = self._checked("web", self.read_web(found.url))
        if not prepared.get("ok"):
            self._unusable(handle, prepared.get("code", "E_WEB_UNAVAILABLE"), found.host, _detail(prepared))
            return
        try:
            self._admit(handle, prepared, "web page", "Web page safety report", prepared.get("host") or found.host)
        except PipelineError as exc:
            self._unusable(handle, exc.code, prepared.get("host") or found.host,
                           exc.params.get("detail", "you chose not to use it"))

    def _checked(self, kind: str, lines: dict) -> dict:
        """A reader's lines -> the prepared page or paste (D106): the web model's worker scores the
        lines, then finish_web / finish_paste run the shared decision. A failed check blocks."""
        if not lines.get("ok"):
            return lines
        from ..injection.classifier import ClassifierFailed
        from ..readers.document.prepare import _blocked

        name = lines.get("name") if isinstance(lines.get("name"), str) else f"the {kind}"
        try:
            if lines.get("stage") != "lines":
                raise ClassifierFailed("the reader gave no lines to check")
            verdict = self._web_worker().verdict(lines["classifier_input"])
            if kind == "web":
                from ..readers.web.prepare import finish_web
                return finish_web(lines, self.level, verdict)
            from ..readers.paste.prepare import finish_paste
            return finish_paste(lines, self.level, verdict)
        except ClassifierFailed as exc:
            return _blocked(name, str(exc))
        except Exception as exc:  # noqa: BLE001 - a malformed reader result: fail closed, no text
            return _blocked(name, f"the web check failed ({type(exc).__name__})")

    def _web_worker(self):
        if self.web_worker is None:
            from ..injection.web_worker import WebWorker
            self.web_worker = WebWorker()
        return self.web_worker

    def _unusable(self, handle: str, code: str, name: str, detail: str) -> None:
        self.unusable[handle] = {"code": code, "name": name, "detail": detail}
        if code != "E_CANCELLED":
            self.ui.say(PipelineError(code, name=name, detail=detail).message)

    def _admit(self, handle: str, prepared: dict, what: str, title: str, name: str) -> None:
        """Show the report, ask or block as the decision says, then keep the readable lines."""
        band = prepared.get("band")
        # Only the kind of source and the band: never the content, its name or its host.
        source = {"document": "document", "web page": "web", "pasted text": "paste"}.get(what, "other")
        telemetry.count("ef_pipeline_reader_verdicts_total", source=source, band=band or "proceed")
        with telemetry.span("pipeline.reader", **{"doc.source": source, "doc.band": band or "proceed"}):
            self._admit_checked(handle, prepared, what, title, name, band)

    def _admit_checked(self, handle: str, prepared: dict, what: str, title: str, name: str, band) -> None:
        if band in ("report", "ask", "block"):
            self.ui.show(title, prepared.get("report_text", ""))
        if band == "block":
            raise PipelineError("E_DOCUMENT_BLOCKED", name=name,
                                detail=f"its risk score {prepared['signals']['S']:.2f} is at the block level "
                                       f"in {FILTERING_LABELS[self.level]} mode")
        if band == "ask" and not self.ui.confirm(ASK.format(what=what), []):
            raise PipelineError("E_CANCELLED")
        self.documents[handle] = prepared

    def attach(self, path: str | Path, name: str | None = None, private: bool = False) -> str:
        """Prepare a file now (extract, injection check, safety decision), show the report,
        ask when the decision says so, and keep only what may be read. Raises when the
        document is blocked or the user says no; then nothing from it is ever used.
        `name`: the file's original name for messages (the wallet copies it into TMPDIR first).
        `private`: the file is read only by a local model, and the user isn't asked (D132)."""
        p = Path(path).expanduser()
        name = name or p.name
        if not p.is_file():
            raise PipelineError("E_DOCUMENT_BLOCKED", name=name, detail="the file doesn't exist")
        if p.suffix.lower() not in SUPPORTED_DOCS:
            raise PipelineError("E_DOCUMENT_BLOCKED", name=name, detail="this file type isn't supported")
        prepared = self.prepare(p.resolve(), self.level)
        if not prepared.get("ok"):
            raise PipelineError("E_DOCUMENT_BLOCKED", name=name, detail=_detail(prepared))
        handle = f"$doc{self._attached + 1}"
        self._admit(handle, prepared, "document", "Document safety report", name)
        self._attached += 1
        if not private and self.settings.reader_may_go_remote():
            zk = "zkAPI " if self.settings.inference_mode == "zkapi" else ""   # Maximum privacy (D127)
            where = ", ".join(f"{zk}{r}" for r in (self.settings.qllm.primary, self.settings.qllm.fallback)
                              if r is not None and r.backend == "remote")
            self.documents[handle]["remote_ok"] = self.ui.confirm(REMOTE_ASK, [f"document model: {where}"])
        remote = "remote" if self.documents[handle].get("remote_ok") else "local"
        telemetry.count("ef_pipeline_documents_attached_total", backend=remote)
        return handle

    def set_level(self, level: str) -> str:
        level = level.strip().lower()
        if level not in LEVELS:
            raise PipelineError("E_CONFIG", detail=f"safety level must be one of {', '.join(LEVELS)}")
        self.level = level
        return level

    def doc_types(self) -> dict[str, str]:
        """What the P-LLM is told about each handle (never a name, an address or content)."""
        out: dict[str, str] = {}
        for h, d in self.documents.items():
            kind = d.get("kind", "document")
            out[h] = ("web page" if kind == "web" else "pasted text" if kind == "paste"
                      else Path(d.get("file", "")).suffix.lower())
        for h in self.unusable:
            out[h] = "web page, could not be read"
        return out


def _detail(prepared: dict) -> str:
    msg = prepared.get("message", "")
    if ": " not in msg:
        return "it could not be read"
    detail = msg.split(": ", 1)[1]
    for tail in (". Nothing from it was read.", ". Nothing from it was used."):
        if detail.endswith(tail):
            return detail[: -len(tail)]
    return detail.rsplit(". Nothing", 1)[0]


def make_session(settings: Settings, ui: UI, progress=None, engine: EngineClient | None = None,
                 run_interpreter: Callable[[dict], dict] | None = None, gateway: ModelGateway | None = None,
                 prepare: Callable[[Path, str], dict] | None = None,
                 read_web: Callable[[str], dict] | None = None,
                 read_paste: Callable[[str, str], dict] | None = None, web_worker=None,
                 ensure_browser: Callable | None = None) -> Session:
    gateway = gateway or ModelGateway(settings)
    if progress is not None:
        gateway.progress = progress
    return Session(
        settings=settings, gateway=gateway, planner=Planner(gateway), ui=ui,
        engine=engine,
        run_interpreter=run_interpreter or (lambda job: run_subprocess(job, settings.interpreter_timeout)),
        prepare=prepare or prepare_subprocess, read_web=read_web or read_web_subprocess,
        read_paste=read_paste or read_paste_subprocess, web_worker=web_worker,
        ensure_browser=ensure_browser or _ensure_browser,
        level=settings.injection_level,
    )


__all__ = ["SUPPORTED_DOCS", "Session", "make_session"]
