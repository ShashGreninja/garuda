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
        """OCR -> injection check -> verified lines only (readers/document/ingest.py)."""
        from ..readers.document.ingest import read_file

        reading = read_file(path, classifier=self.injection_classifier)
        handle = self.add_document(reading.name, reading.text, origin="ocr")
        doc = self.documents[handle]
        doc.taint_reasons = reading.taint_reasons
        doc.suspect_addresses = reading.result.suspect_addresses
        doc.tainted = doc.tainted or reading.tainted
        return handle

    def display(self, text: str) -> str:
        return self.vault.unmask(text)
