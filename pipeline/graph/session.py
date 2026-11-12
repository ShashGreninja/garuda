"""Per-CLI-session objects that must never enter graph state or a model prompt.

The vault (token -> address), loaded documents, reader candidates and the
wallet directory live here, outside the LangGraph checkpoint. Graph state holds
only masked text and small task records.
"""
from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

from ..core.config import Settings
from ..core.errors import PipelineError
from ..core.models import ModelGateway
from ..core.registry import Registry
from ..core.security import secrets
from ..core.security.vault import Vault
from ..readers.base import Candidate, Document
from ..sinks.policy_engine import Directory
from ..utilities.base import PreparedAction


@dataclass
class Session:
    settings: Settings
    gateway: ModelGateway
    registry: Registry
    sinks: dict
    directory: Directory
    vault: Vault = field(default_factory=Vault)
    documents: dict[str, Document] = field(default_factory=dict)
    candidates: dict[str, list[Candidate]] = field(default_factory=dict)
    picks: dict[str, int] = field(default_factory=dict)
    prepared: list[PreparedAction] = field(default_factory=list)
    task_texts: list[str] = field(default_factory=list)   # masked user texts of the current task
    emit: Callable[[str], None] = print                    # shows text to the user immediately
    injection_classifier: Callable | None = None           # tests only; None = the local model
    payee_lookups: dict[str, bool | None] = field(default_factory=dict)  # engine answers, current task only

    # ---- engine lookups (code only; never put into a prompt) ------------------------
    def payee_saved(self, name: str) -> bool | None:
        """Is `name` a saved payee? Asked of the policy engine once per name per task."""
        key = name.strip().lower()
        if key not in self.payee_lookups:
            self.payee_lookups[key] = self.sinks["policy_engine"].payee_saved(key)
        return self.payee_lookups[key]

    def is_wallet(self, name: str) -> bool | None:
        if not self.directory.available:
            return None
        return name in self.directory.wallets

    def is_own_address(self, address: str) -> bool | None:
        if not self.directory.available:
            return None
        return address.lower() in self.directory.own_addresses

    def end_task(self) -> None:
        """Forget per-task state, so the next task asks the engine afresh."""
        self.prepared = []
        self.picks.clear()
        self.candidates.clear()
        self.payee_lookups.clear()

    def refresh_directory(self) -> None:
        """Re-read wallets and masking names after an engine run (it may have saved a new payee)."""
        fresh = self.sinks["policy_engine"].directory()
        if fresh.available:
            self.directory = fresh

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
        return self.vault.mask(text)

    def add_document(self, name: str, text: str, origin: str = "txt") -> str:
        finding = secrets.scan(text or "")
        if finding is not None:
            raise PipelineError("E_SENSITIVE_INPUT", kind=finding.kind)
        reader = self.registry.readers["document"].handler
        handle = f"$doc{len(self.documents) + 1}"
        self.documents[handle] = reader.load_text(handle, name, text, origin)
        return handle

    def add_document_file(self, path: str | Path) -> str:
        """OCR -> injection check -> save tagged lines; the reader text is every line, with placeholders (D31)."""
        from ..readers.document.ingest import read_file

        reading = read_file(path, classifier=self.injection_classifier)
        handle = self.add_document(reading.name, reading.text, origin="ocr")
        doc = self.documents[handle]
        doc.taint_reasons = reading.taint_reasons
        doc.suspect_addresses = reading.result.suspect_addresses
        doc.scan_lines = tuple(reading.result.message.lines)
        doc.tainted = doc.tainted or reading.tainted
        return handle

    def display(self, text: str) -> str:
        return self.vault.unmask(text)
