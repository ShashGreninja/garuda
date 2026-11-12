"""The contract every reader implements.

A reader gets untrusted content, and only that: no user text, no names, no
memory. Everything it returns is labelled UNTRUSTED by the caller.
"""
from __future__ import annotations

from dataclasses import dataclass, field
from typing import Protocol

from ..core.doc_contract import ScanLine


@dataclass
class Document:
    handle: str                    # "$doc1": the only thing the P-LLM learns about it
    name: str                      # file name, for the user
    text: str = field(repr=False)  # sanitized text; never logged, never shown to the P-LLM
    origin: str = "txt"            # "txt" | "ocr" | "native-fallback"
    removed_invisible: int = 0
    tainted: bool = False
    taint_reasons: tuple[str, ...] = ()            # line numbers and labels only, never text
    suspect_addresses: frozenset[str] = frozenset()  # lower-case; the injection rule caught them
    scan_lines: tuple[ScanLine, ...] = field(default=(), repr=False)


@dataclass
class Candidate:
    fields: dict                   # validated, typed values
    source: str                    # e.g. "invoice.txt chunk 0"
    tainted: bool = False
    notes: tuple[str, ...] = ()
    # field ("address", "amount") -> where it was read when that was only image OCR lines
    # (readers/document/evidence.Unverified); verified fields are absent. Plain code sets it.
    unverified: dict = field(default_factory=dict)


class Reader(Protocol):
    def load_text(self, handle: str, name: str, text: str, origin: str = "txt") -> Document: ...
    def extract(self, doc: Document, own_addresses: set[str]) -> list[Candidate]: ...
    def describe(self, candidate: Candidate) -> str: ...
