"""The single ingest output: an untrusted Document of visible lines plus security findings."""
from __future__ import annotations

from dataclasses import dataclass, field


@dataclass(frozen=True)
class Line:
    index: int             # global, 0-based, stable: evidence points here
    text: str              # normalised visible text
    page: int | None
    origin: str            # "text" | "ocr" | "html" | "table"


@dataclass(frozen=True)
class DocFinding:
    kind: str              # e.g. hidden_text, injection:redirect_payment, ocr_mismatch, secret
    severity: str          # info | warn | high | critical
    message: str
    excerpt: str = ""
    page: int | None = None
    line: int | None = None


@dataclass
class Document:
    handle: str            # "$doc1": the only thing the P-LLM learns about it
    name: str              # file name or final URL
    kind: str              # pdf | image | csv | text | html | web | paste
    sha256: str
    lines: list[Line] = field(default_factory=list)
    findings: list[DocFinding] = field(default_factory=list)
    pages: int = 1
    isolation: str = ""
    ocr_pages: list[int] = field(default_factory=list)

    def add(self, kind: str, severity: str, message: str, excerpt: str = "", page: int | None = None,
            line: int | None = None) -> None:
        self.findings.append(DocFinding(kind, severity, message, excerpt[:200], page, line))

    @property
    def blocked(self) -> bool:
        return any(f.severity == "critical" for f in self.findings)

    def summary_for_planner(self) -> str:
        """The P-LLM never sees content; it gets only this content-free description."""
        rows = sum(1 for ln in self.lines if " | " in ln.text or "," in ln.text)
        return f"{self.handle}: {self.kind}, {self.pages} page(s), {len(self.lines)} line(s), ~{rows} table-like row(s)"
