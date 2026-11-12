"""OCR output -> the OCR message (pipeline/core/doc_contract.py). The only code that knows extract.py's format.

extract.py (copied verbatim from branch f0101_ocr) returns detailed per-page
sections, including native text lines and OCR-only image lines. The adapter
maps those into

    {"file", "ok": true, "pages": [{"page", "lines": [{"line", "status", "text"}]}]}

with line numbers restarting on each page. This module turns that into

    {"lines": [{"tag", "content", "line", "page", "origin"}]}

with line numbers running across the whole document.

| extract.py status            | tag          | content                    |
|------------------------------|--------------|----------------------------|
| verified                     | verified     | the line, exact            |
| text (txt/md/csv: no visual check exists) | verified | the line          |
| unverified text-layer line | unverified | "ocr not detected" |
| OCR-only image/scan line | unverified | actual OCR text |
| injection (white text)       | white_text   | WHITE_TEXT_CONTENT         |
| anything else                | unverified   | OCR_UNVERIFIED_CONTENT (fail closed) |

Blank lines are dropped. A line longer than MAX_LINE_CHARS becomes unverified.

Facts that are not part of the message (whether any visual check ran, how many
invisible characters the extractor removed) come back next to it in OcrResult,
so the caller can taint the document without widening the message.
"""
from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from ..core.doc_contract import (MAX_LINE_CHARS, OCR_UNVERIFIED_CONTENT, WHITE_TEXT_CONTENT,
                                 LineOrigin, OcrLine, OcrMessage, OcrTag)


class OcrFailed(Exception):
    """extract.py could not read the file. The message is safe to show: no document text."""


@dataclass(frozen=True)
class OcrResult:
    message: OcrMessage
    pages: int
    visually_checked: bool        # False if any page had no render/OCR cross-check (txt, csv, images)
    hidden_chars_removed: int     # invisible characters extract.py dropped from txt/csv input


_UNCHECKED_STATUSES = {"text", "ocr"}


def _entry(status: str, text: str, line: int, page: int = 1,
           origin: LineOrigin = LineOrigin.TEXT) -> OcrLine | None:
    text = text if isinstance(text, str) else ""
    if status in ("verified", "text"):
        if not text.strip():
            return None
        if len(text) > MAX_LINE_CHARS:
            return OcrLine(tag=OcrTag.UNVERIFIED, content=OCR_UNVERIFIED_CONTENT, line=line,
                           page=page, origin=LineOrigin.TEXT)
        return OcrLine(tag=OcrTag.VERIFIED, content=text, line=line, page=page, origin=origin)
    if status == "injection":
        return OcrLine(tag=OcrTag.WHITE_TEXT, content=WHITE_TEXT_CONTENT, line=line,
                       page=page, origin=origin)
    if status == "ocr" and origin is LineOrigin.IMAGE and text.strip():
        return OcrLine(tag=OcrTag.UNVERIFIED, content=text, line=line, page=page, origin=origin)
    return OcrLine(tag=OcrTag.UNVERIFIED, content=OCR_UNVERIFIED_CONTENT, line=line,
                   page=page, origin=LineOrigin.TEXT)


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
    for page_index, page in enumerate(pages, 1):
        for raw in (page or {}).get("lines") or []:
            status = str(raw.get("status") or "")
            origin = LineOrigin(raw.get("origin", "text"))
            page_number = int((page or {}).get("page") or page_index)
            if status == "ocr" and origin is LineOrigin.IMAGE:
                texts = []
                for source_line in (raw.get("text") or "").splitlines():
                    texts.extend(source_line[i:i + MAX_LINE_CHARS]
                                 for i in range(0, len(source_line), MAX_LINE_CHARS))
            else:
                texts = [raw.get("text")]
            for text in texts:
                entry = _entry(status, text, n + 1, page_number, origin)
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
    pages = []
    for page_no, sec in enumerate(sections, 1):
        rows = []
        if sec.get("method") == "native-fallback":
            rows = [{"status": "unverified", "text": OCR_UNVERIFIED_CONTENT, "origin": "text"}]
        elif "lines" in sec:
            for raw in sec["lines"]:
                status = raw.get("status") or "unverified"
                if status == "unverified":
                    text = OCR_UNVERIFIED_CONTENT
                    origin = "text"
                elif status == "ocr":
                    text = raw.get("text") or ""
                    origin = "image"
                else:
                    text = raw.get("text") or WHITE_TEXT_CONTENT
                    origin = "text"
                rows.append({"status": status, "text": text, "origin": origin})
        elif sec.get("section") in ("text", "rows"):
            rows = [{"status": "text", "text": t, "origin": "text"}
                    for t in (sec.get("text") or "").splitlines() if t.strip()]
        else:
            rows = [{"status": "ocr", "text": t, "origin": "image"}
                    for t in (sec.get("text") or "").splitlines() if t.strip()]
        numbered = []
        for line_no, row in enumerate(rows, 1):
            numbered.append({"line": line_no, **row})
        pages.append({"page": page_no, "lines": numbered})
    result = {"file": detailed["file"], "ok": True, "pages": pages}
    message, checked = to_ocr_message(result)
    images_only = any(sec.get("section") == "image (OCR)" for sec in sections)
    return OcrResult(
        message=message,
        pages=len(sections),
        visually_checked=checked and not images_only,
        hidden_chars_removed=sum(int(sec.get("hidden_chars_removed") or 0) for sec in sections),
    )


__all__ = ["OcrFailed", "OcrResult", "ocr_file", "to_ocr_message"]
