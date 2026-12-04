"""The document message: what the extractor produces and the safety decision consumes.

Copied from branch f010102_ocr_injection (doc_tools/doc_contract.py) and changed for
this pipeline's document-safety rules (docs/pipeline/new/DOCUMENT-SAFETY.md):

    {"file": "invoice.pdf", "delta": 81.1,
     "lines": [{"line": 1, "page": 1, "origin": "text",  "tag": "verified",   "content": "INVOICE #2026-114"},
               {"line": 2, "page": 1, "origin": "text",  "tag": "unverified", "content": "<text-layer reading>"},
               {"line": 3, "page": 1, "origin": "image", "tag": "ocr_only",   "content": "<OCR reading>"},
               {"line": 4, "page": 1, "origin": "text",  "tag": "white_text", "content": "<the hidden text>"}]}

Tags set by the extractor:
    verified    the text layer and OCR agree; or a txt/md/csv line (nothing is drawn to check)
    unverified  the text layer and OCR disagree; content is the text-layer reading
    ocr_only    only OCR could read it (image, scan, picture inside a PDF)
    white_text  the line holds hidden text of any kind (white, tiny, transparent, covered,
                off-page, invisible Unicode); content is the whole line including the hidden part
    hidden_ui   web pages only: text hidden the way page furniture is (a menu, navigation, a
                dialog, a closed <details>, something a button opens) or a short hidden label
                (4 words or fewer, no digits); withheld like white_text but not counted in S
The classifier adds:
    injection   a line of any tag that the injection classifier flagged

Line numbers run across the whole document and increase; pages start at 1.
`delta` = hidden characters removed + 0.1 if any line is unverified or ocr_only (as in the
source branch). The JSON Schema in schemas/doc/document.schema.json mirrors these models.
"""
from __future__ import annotations

import json
from enum import StrEnum
from typing import Annotated

from pydantic import BaseModel, ConfigDict, Field, StrictInt, model_validator

MAX_LINES = 20_000          # a 200-page PDF at ~100 lines a page
MAX_LINE_CHARS = 4_000


class LineTag(StrEnum):
    VERIFIED = "verified"
    UNVERIFIED = "unverified"
    OCR_ONLY = "ocr_only"
    WHITE_TEXT = "white_text"
    HIDDEN_UI = "hidden_ui"
    INJECTION = "injection"


class LineOrigin(StrEnum):
    TEXT = "text"      # a text layer (PDF/DOCX/XLSX) or a plain-text file
    IMAGE = "image"    # OCR of pixels only


class Reliability(StrEnum):
    """How far a value read from a line can be trusted (meta 405 and 601)."""
    VERIFIED = "verified"
    RELIABLE_UNVERIFIED = "reliable_unverified"      # text layer read; OCR disagreed
    UNRELIABLE_UNVERIFIED = "unreliable_unverified"  # OCR only: nothing to check it against


RELIABILITY = {
    LineTag.VERIFIED: Reliability.VERIFIED,
    LineTag.UNVERIFIED: Reliability.RELIABLE_UNVERIFIED,
    LineTag.OCR_ONLY: Reliability.UNRELIABLE_UNVERIFIED,
    LineTag.WHITE_TEXT: Reliability.RELIABLE_UNVERIFIED,   # only ever read on easy
    LineTag.HIDDEN_UI: Reliability.RELIABLE_UNVERIFIED,    # only ever read on easy
}
RELIABILITY_ORDER = [Reliability.VERIFIED, Reliability.RELIABLE_UNVERIFIED, Reliability.UNRELIABLE_UNVERIFIED]

# Content of a line that is withheld from the Q-LLM, in every stored or shown message.
INJECTION_CONTENT = "Injection detected"
WHITE_TEXT_CONTENT = "White text detected"
HIDDEN_UI_CONTENT = "Hidden page element"
PLACEHOLDERS = {LineTag.INJECTION: INJECTION_CONTENT, LineTag.WHITE_TEXT: WHITE_TEXT_CONTENT,
                LineTag.HIDDEN_UI: HIDDEN_UI_CONTENT}

LineNo = Annotated[StrictInt, Field(ge=1)]
Content = Annotated[str, Field(min_length=1, max_length=MAX_LINE_CHARS)]


class _Strict(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True, strict=True)


class DocLine(_Strict):
    tag: LineTag
    content: Content
    line: LineNo
    page: LineNo = 1
    origin: LineOrigin = LineOrigin.TEXT

    @model_validator(mode="after")
    def _content(self):
        if not self.content.strip():
            raise ValueError(f"line {self.line}: a line needs text")
        if self.tag is LineTag.OCR_ONLY and self.origin is not LineOrigin.IMAGE:
            raise ValueError(f"line {self.line}: ocr_only lines come from images")
        return self


class DocMessage(_Strict):
    file: str = Field(min_length=1, max_length=1024)
    lines: list[DocLine] = Field(max_length=MAX_LINES)
    delta: float = Field(ge=0, allow_inf_nan=False)
    pages: StrictInt = Field(default=1, ge=0)

    @model_validator(mode="after")
    def _numbers(self):
        prev = 0
        for ln in self.lines:
            if ln.line <= prev:
                raise ValueError(f"line {ln.line}: line numbers must be unique and increasing")
            prev = ln.line
        if any(ln.tag in (LineTag.UNVERIFIED, LineTag.OCR_ONLY) for ln in self.lines) and self.delta < 0.1:
            raise ValueError("an unverified or ocr_only line requires a delta of at least 0.1")
        return self

    def counts(self) -> dict[str, int]:
        out = {t.value: 0 for t in LineTag}
        for ln in self.lines:
            out[ln.tag.value] += 1
        return out


def parse_document(data: str | bytes | dict) -> DocMessage:
    """Validate a document message from JSON text or a dict. Raises pydantic.ValidationError."""
    if isinstance(data, dict):   # same rules as JSON text: "1" or 1.0 is not a line number
        data = json.dumps(data)
    return DocMessage.model_validate_json(data)


def worst(reliabilities) -> Reliability:
    vals = [Reliability(r) for r in reliabilities]
    return max(vals, key=RELIABILITY_ORDER.index) if vals else Reliability.VERIFIED


__all__ = ["DocLine", "DocMessage", "INJECTION_CONTENT", "LineOrigin", "LineTag", "MAX_LINE_CHARS",
           "PLACEHOLDERS", "RELIABILITY", "Reliability", "WHITE_TEXT_CONTENT", "parse_document", "worst"]
