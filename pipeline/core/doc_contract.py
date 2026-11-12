"""The two messages of the document path: OCR -> injection detector -> pipeline.

    OCR message (pipeline/ocr/adapter.py writes it, the detector reads it):
        {"lines": [{"tag": "verified",   "content": "<the verified text>", "line": 1, "page": 1, "origin": "text"},
                   {"tag": "unverified", "content": "<image OCR text>",      "line": 2, "page": 1, "origin": "image"},
                   {"tag": "white_text", "content": WHITE_TEXT_CONTENT,      "line": 3, "page": 1, "origin": "text"}]}

    Scan message (pipeline/injection/detect.py writes it, the document reader reads it):
        {"lines": [{"tag": "verified",   "content": "<the actual line>",   "line": 1, "page": 1, "origin": "text"},
                   {"tag": "injection",  "content": INJECTED_CONTENT,       "line": 4, "page": 1, "origin": "text"},
                   {"tag": "unverified", "content": "<image OCR text>",     "line": 2, "page": 1, "origin": "image"}]}

Every entry carries page and line numbers. Line numbers run across the whole
document. Image OCR lines retain their recognized text with origin `image`;
unverified text-layer lines carry the OCR placeholder. Lines the injection
classifier flagged carry `injection detected`; OCR white text and the detector's
other hits (address rule, hidden tag characters) carry `white text`.

The macros below are the only place these strings are written. The JSON
Schemas in schemas/doc/ mirror these models; tests keep the two in step.
"""
from __future__ import annotations

import json
from enum import StrEnum
from typing import Annotated

from pydantic import BaseModel, ConfigDict, Field, StrictInt, model_validator

# ---- macros ----------------------------------------------------------------------
OCR_UNVERIFIED_CONTENT = "ocr not detected"  # text-layer line OCR could not verify
SCAN_UNVERIFIED_CONTENT = OCR_UNVERIFIED_CONTENT
WHITE_TEXT_CONTENT = "white text"            # OCR found hidden (white) text on the line
INJECTED_CONTENT = "injection detected"       # the injection classifier flagged the line; its text is withheld

# Codes for document values that reach the engine payload unverified (`unverified[].code`).
# Only ever add a code; never renumber or reuse one (the engine maps them to text).
UNVERIFIED_IMAGE_OCR = 1     # read by OCR from an image or scan: nothing to check it against
UNVERIFIED_CODES = {UNVERIFIED_IMAGE_OCR: "read by OCR from an image, nothing to check it against"}

MAX_LINES = 20_000          # a 200-page PDF at ~100 lines a page
MAX_LINE_CHARS = 4_000


class OcrTag(StrEnum):
    VERIFIED = "verified"
    UNVERIFIED = "unverified"
    WHITE_TEXT = "white_text"


class ScanTag(StrEnum):
    VERIFIED = "verified"
    INJECTION = "injection"
    UNVERIFIED = "unverified"


class LineOrigin(StrEnum):
    TEXT = "text"
    IMAGE = "image"


OCR_MACROS: dict[OcrTag, tuple[str, ...]] = {
    OcrTag.WHITE_TEXT: (WHITE_TEXT_CONTENT,),
}
SCAN_MACROS: dict[ScanTag, tuple[str, ...]] = {
    ScanTag.INJECTION: (INJECTED_CONTENT, WHITE_TEXT_CONTENT),
}

LineNo = Annotated[StrictInt, Field(ge=1)]
Content = Annotated[str, Field(min_length=1, max_length=MAX_LINE_CHARS)]


class _Strict(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True, strict=True)


def _check_content(tag, content: str, macros: dict) -> None:
    allowed = macros.get(tag)
    if allowed is not None and content not in allowed:
        raise ValueError(f"tag {tag.value!r} must carry one of {allowed!r}")
    if allowed is None and not content.strip():
        raise ValueError(f"tag {tag.value!r} needs the line's text")


def _check_numbers(lines) -> None:
    prev = 0
    for ln in lines:
        if ln.line <= prev:
            raise ValueError(f"line {ln.line}: line numbers must be unique and increasing")
        prev = ln.line


class OcrLine(_Strict):
    tag: OcrTag
    content: Content
    line: LineNo
    page: LineNo = 1
    origin: LineOrigin = LineOrigin.TEXT

    @model_validator(mode="after")
    def _content(self):
        _check_content(self.tag, self.content, OCR_MACROS)
        if self.tag is OcrTag.UNVERIFIED and self.origin is LineOrigin.TEXT and self.content != OCR_UNVERIFIED_CONTENT:
            raise ValueError("unverified text-layer lines must carry the OCR placeholder")
        return self


class OcrMessage(_Strict):
    lines: list[OcrLine] = Field(max_length=MAX_LINES)

    @model_validator(mode="after")
    def _numbers(self):
        _check_numbers(self.lines)
        return self


class ScanLine(_Strict):
    tag: ScanTag
    content: Content
    line: LineNo
    page: LineNo = 1
    origin: LineOrigin = LineOrigin.TEXT

    @model_validator(mode="after")
    def _content(self):
        _check_content(self.tag, self.content, SCAN_MACROS)
        if self.tag is ScanTag.UNVERIFIED and self.origin is LineOrigin.TEXT and self.content != SCAN_UNVERIFIED_CONTENT:
            raise ValueError("unverified text-layer lines must carry the OCR placeholder")
        return self


class ScanMessage(_Strict):
    lines: list[ScanLine] = Field(max_length=MAX_LINES)

    @model_validator(mode="after")
    def _numbers(self):
        _check_numbers(self.lines)
        return self

    def verified_text(self) -> str:
        """The text the Q-LLM may read: verified lines only, in order."""
        return "\n".join(ln.content for ln in self.lines if ln.tag is ScanTag.VERIFIED)

    def reader_text(self) -> str:
        """The text the Q-LLM reads: every line, in order (D31). Verified lines and image
        OCR text as read; withheld lines as their placeholder (`injection detected`,
        `white text`, `ocr not detected`), so the reader sees where text was removed."""
        return "\n".join(ln.content for ln in self.lines)

    def counts(self) -> dict[str, int]:
        out = {t.value: 0 for t in ScanTag}
        for ln in self.lines:
            out[ln.tag.value] += 1
        return out


def parse_ocr(data: str | bytes | dict) -> OcrMessage:
    """Validate an OCR message from JSON text or a dict. Raises pydantic.ValidationError."""
    if isinstance(data, dict):   # same rules as JSON text: "1" or 1.0 is not a line number
        data = json.dumps(data)
    return OcrMessage.model_validate_json(data)


def parse_scan(data: str | bytes | dict) -> ScanMessage:
    if isinstance(data, dict):
        data = json.dumps(data)
    return ScanMessage.model_validate_json(data)


__all__ = [
    "INJECTED_CONTENT", "OCR_UNVERIFIED_CONTENT",
    "SCAN_UNVERIFIED_CONTENT", "WHITE_TEXT_CONTENT", "LineOrigin", "OcrLine", "OcrMessage", "OcrTag",
    "ScanLine", "ScanMessage", "ScanTag", "parse_ocr", "parse_scan",
]
