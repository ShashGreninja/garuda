"""OCR output -> the OCR message (pipeline/core/doc_contract.py). The only code that knows extract.py's format.

extract.py (copied verbatim from branch f0101_ocr) returns

    {"file", "ok": true, "pages": [{"page", "lines": [{"line", "status", "text"}]}]}

with line numbers restarting on each page. This module turns that into

    {"lines": [{"tag", "content", "line"}]}

with line numbers running across the whole document.

| extract.py status            | tag          | content                    |
|------------------------------|--------------|----------------------------|
| verified                     | verified     | the line, exact            |
| text (txt/md/csv: no visual check exists) | verified | the line          |
| unverified (any text, including OCR-only scans) | unverified | OCR_UNVERIFIED_CONTENT |
| injection (white text)       | white_text   | WHITE_TEXT_CONTENT         |
| anything else                | unverified   | OCR_UNVERIFIED_CONTENT (fail closed) |

Blank lines are dropped. A line longer than MAX_LINE_CHARS becomes unverified.

Facts that are not part of the message (whether any visual check ran, how many
invisible characters the extractor removed) come back next to it in OcrResult,
so the caller can taint the document without widening the message.
"""
from __future__ import annotations

import unicodedata
from dataclasses import dataclass
from pathlib import Path

from ..core.doc_contract import (MAX_LINE_CHARS, OCR_UNVERIFIED_CONTENT, WHITE_TEXT_CONTENT,
                                 OcrLine, OcrMessage, OcrTag)


class OcrFailed(Exception):
    """extract.py could not read the file. The message is safe to show: no document text."""


@dataclass(frozen=True)
class OcrResult:
    message: OcrMessage
    pages: int
    visually_checked: bool        # False if any page had no render/OCR cross-check (txt, csv, images)
    hidden_chars_removed: int     # invisible characters extract.py dropped from txt/csv input
    markup_hidden_removed: int = 0  # Markdown parts a reader never sees: link targets, comments, HTML (BUG-028)


_UNCHECKED_STATUSES = {"text"}


def _entry(status: str, text: str, line: int) -> OcrLine | None:
    # NFKC here, once, so the injection rule, the classifier and the reader all see the same
    # text: a fullwidth address used to pass the rule and only became real later (BUG-027).
    text = unicodedata.normalize("NFKC", text) if isinstance(text, str) else ""
    if status in ("verified", "text"):
        if not text.strip():
            return None
        if len(text) > MAX_LINE_CHARS:
            return OcrLine(tag=OcrTag.UNVERIFIED, content=OCR_UNVERIFIED_CONTENT, line=line)
        return OcrLine(tag=OcrTag.VERIFIED, content=text, line=line)
    if status == "injection":
        return OcrLine(tag=OcrTag.WHITE_TEXT, content=WHITE_TEXT_CONTENT, line=line)
    return OcrLine(tag=OcrTag.UNVERIFIED, content=OCR_UNVERIFIED_CONTENT, line=line)


def to_ocr_message(result: dict) -> tuple[OcrMessage, bool]:
    """extract() result -> (OCR message, every line had a visual check). Raises OcrFailed."""
    if not isinstance(result, dict) or result.get("ok") is not True:
        raise OcrFailed("the document could not be read")
    pages = result.get("pages")
    if not isinstance(pages, list):
        raise OcrFailed("the OCR result has no pages")
    lines: list[OcrLine] = []
    checked = True
    n = 0
    for page in pages:
        for raw in (page or {}).get("lines") or []:
            status = str(raw.get("status") or "")
            entry = _entry(status, raw.get("text"), n + 1)
            if entry is None:
                continue
            n += 1
            if status in _UNCHECKED_STATUSES:
                checked = False
            lines.append(entry)
    return OcrMessage(lines=lines), checked


def ocr_file(path: str | Path) -> OcrResult:
    """Run extract.py on one file and build the OCR message. Raises OcrFailed."""
    from . import extract as ex

    detailed = ex.extract_detailed(path)
    if not detailed.get("ok"):
        # extract.py's error string can name the path; keep only the kind of failure.
        raise OcrFailed("the document could not be read (unsupported type or unreadable file)")
    sections = detailed["sections"]
    # Same transformation as extract.extract(), without running the extraction twice.
    result = {"file": detailed["file"], "ok": True,
              "pages": [{"page": i, "lines": ex._numbered(ex._page(sec))}
                        for i, sec in enumerate(sections, 1)]}
    message, checked = to_ocr_message(result)
    images_only = any(sec.get("section") == "image (OCR)" for sec in sections)
    return OcrResult(
        message=message,
        pages=len(sections),
        visually_checked=checked and not images_only,
        hidden_chars_removed=sum(int(sec.get("hidden_chars_removed") or 0) for sec in sections),
        markup_hidden_removed=sum(int(sec.get("markup_hidden_removed") or 0) for sec in sections),
    )


__all__ = ["OcrFailed", "OcrResult", "ocr_file", "to_ocr_message"]
