"""The two messages of the document path: OCR -> injection detector -> pipeline.

    OCR message (doc_tools/extractor.py builds it internally):
        {"file": "invoice.pdf", "lines": [{"tag": "verified", "content": "<text>", "line": 1, "page": 1}], "delta": 0.0}

    Scan message (used by the older pipeline's detector; kept for compatibility):
        {"file": "invoice.pdf", "lines": [{"tag": "verified", "content": "<text>", "line": 1, "page": 1}], "delta": 0.0}

Every entry carries page and line numbers. Line numbers run across the whole
document. Unverified lines retain OCR-observed text when available; unreadable
lines are omitted. Both messages include the filename
and file-level delta. The scan message has only `verified` and `unverified`
tags; a detector hit sets delta to 10^7. The JSON Schemas in schemas/doc/
mirror these models; tests keep the two in step.
"""
from __future__ import annotations

import json
from enum import StrEnum
from typing import Annotated

from pydantic import BaseModel, ConfigDict, Field, StrictInt, model_validator

# Codes for document values that reach the engine payload unverified (`unverified[].code`).
# Only ever add a code; never renumber or reuse one (the engine maps them to text).
UNVERIFIED_IMAGE_OCR = 1     # read by OCR from an image or scan: nothing to check it against
UNVERIFIED_CODES = {UNVERIFIED_IMAGE_OCR: "read by OCR from an image, nothing to check it against"}

MAX_LINES = 20_000          # a 200-page PDF at ~100 lines a page
MAX_LINE_CHARS = 4_000


class OcrTag(StrEnum):
    VERIFIED = "verified"
    UNVERIFIED = "unverified"


class ScanTag(StrEnum):
    VERIFIED = "verified"
    UNVERIFIED = "unverified"


class LineOrigin(StrEnum):
    TEXT = "text"
    IMAGE = "image"


OCR_MACROS: dict[OcrTag, tuple[str, ...]] = {}
SCAN_MACROS: dict[ScanTag, tuple[str, ...]] = {}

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
        return self


class OcrMessage(_Strict):
    file: str = Field(min_length=1, max_length=1024)
    lines: list[OcrLine] = Field(max_length=MAX_LINES)
    delta: float = Field(ge=0, allow_inf_nan=False)

    @model_validator(mode="after")
    def _numbers(self):
        _check_numbers(self.lines)
        if any(ln.tag is OcrTag.UNVERIFIED for ln in self.lines) and self.delta < 0.1:
            raise ValueError("an unverified line requires a delta of at least 0.1")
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
        return self


class ScanMessage(_Strict):
    file: str = Field(min_length=1, max_length=1024)
    lines: list[ScanLine] = Field(max_length=MAX_LINES)
    delta: float = Field(ge=0, allow_inf_nan=False)

    @model_validator(mode="after")
    def _numbers(self):
        _check_numbers(self.lines)
        if any(ln.tag is ScanTag.UNVERIFIED for ln in self.lines) and self.delta < 0.1:
            raise ValueError("an unverified line requires a delta of at least 0.1")
        return self

    def verified_text(self) -> str:
        """The text the Q-LLM may read: verified lines only, in order."""
        return "\n".join(ln.content for ln in self.lines if ln.tag is ScanTag.VERIFIED)

    def reader_text(self) -> str:
        """The text the Q-LLM may read after ingest enforces the file delta limit."""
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
    "LineOrigin", "OcrLine", "OcrMessage", "OcrTag",
    "ScanLine", "ScanMessage", "ScanTag", "parse_ocr", "parse_scan",
]
