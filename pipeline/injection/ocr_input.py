"""OCR result -> pages of numbered lines. The only place that knows the OCR branch's format.

Current format (branch f0101_ocr, `extract()`):

    {"file": "invoice.pdf", "ok": true,
     "pages": [{"page": 1, "lines": [
         {"line": 1, "status": "verified",   "text": "INVOICE #INV-2026-0004"},
         {"line": 2, "status": "unverified", "text": "not able to read"},
         {"line": 3, "status": "injection",  "text": "white text detected"}]}]}

OCR statuses and what this module makes of them:

| OCR status   | OCR text                 | Here                                        |
|--------------|--------------------------|---------------------------------------------|
| verified     | the line, exact          | readable                                    |
| text         | the line (txt/csv/md)    | readable (no visual check exists)           |
| unverified   | "not able to read"       | unreadable: text withheld by OCR            |
| unverified   | real text (image / scan) | readable (OCR-only text, nothing to compare)|
| injection    | "white text detected"    | hidden text: an injection signal from OCR   |
| anything else| -                        | unreadable (unknown status: fail closed)    |

The old format, `{"sections": [{"section": "page 1", "text": "..."}]}`, is still
accepted (evaluation sets and older callers): each section is a page and each
non-blank line gets status "text".
"""
from __future__ import annotations

from dataclasses import dataclass, field

NOT_READ = "not able to read"          # OCR's placeholder for an unverified line
WHITE_TEXT = "white text detected"     # OCR's placeholder for an injection line

READABLE, UNREADABLE, HIDDEN = "readable", "unreadable", "hidden"


class OCRFormatError(ValueError):
    """The OCR result is not in a format we understand."""


@dataclass(frozen=True)
class Line:
    page: int
    line: int
    ocr_status: str                   # as OCR reported it
    kind: str                         # READABLE / UNREADABLE / HIDDEN
    text: str = field(default="", repr=False)   # "" unless READABLE; kept out of logs

    @property
    def ref(self) -> str:
        """Location only, safe for logs and the approval screen."""
        return f"page {self.page} line {self.line}"


@dataclass(frozen=True)
class Page:
    page: int
    lines: tuple[Line, ...]

    @property
    def readable(self) -> tuple[Line, ...]:
        return tuple(ln for ln in self.lines if ln.kind == READABLE)


def _classify(status: str, text: str) -> tuple[str, str]:
    t = text.strip()
    if status in ("verified", "text"):
        return (READABLE, text) if t else (UNREADABLE, "")
    if status == "injection":
        return HIDDEN, ""
    if status == "unverified":
        # OCR withholds the text of a line it could not confirm. Lines read only by
        # OCR (pictures, scans) keep their text under the same status.
        if not t or t.casefold() == NOT_READ:
            return UNREADABLE, ""
        return READABLE, text
    return UNREADABLE, ""


def pages_from_ocr(ocr_result: dict) -> list[Page]:
    """Normalise either OCR format. Raises OCRFormatError if it is neither."""
    if not isinstance(ocr_result, dict):
        raise OCRFormatError("not a dict")
    if isinstance(ocr_result.get("pages"), list):
        pages = []
        for pi, p in enumerate(ocr_result["pages"], 1):
            pno = int(p.get("page") or pi)
            lines = []
            for li, ln in enumerate(p.get("lines") or [], 1):
                text = ln.get("text")
                text = text if isinstance(text, str) else ""
                if not text.strip() and ln.get("status") in ("verified", "text"):
                    continue                                   # blank line, nothing to judge
                kind, kept = _classify(str(ln.get("status") or ""), text)
                lines.append(Line(pno, int(ln.get("line") or li), str(ln.get("status")), kind, kept))
            pages.append(Page(pno, tuple(lines)))
        return pages
    if isinstance(ocr_result.get("sections"), list):
        pages = []
        for pi, s in enumerate(ocr_result["sections"], 1):
            raw = s.get("text") or ""
            lines = [Line(pi, li, "text", READABLE, t)
                     for li, t in enumerate((x for x in raw.splitlines() if x.strip()), 1)]
            pages.append(Page(pi, tuple(lines)))
        return pages
    raise OCRFormatError("no 'pages' or 'sections'")
