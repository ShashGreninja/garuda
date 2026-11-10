"""The two messages of the document path: OCR -> injection detector -> pipeline.

    OCR message (pipeline/ocr/adapter.py writes it, the detector reads it):
        {"lines": [{"tag": "verified",   "content": "<the verified text>", "line": 1},
                   {"tag": "unverified", "content": OCR_UNVERIFIED_CONTENT, "line": 2},
                   {"tag": "white_text", "content": WHITE_TEXT_CONTENT,     "line": 3}]}

    Scan message (pipeline/injection/detect.py writes it, the document reader reads it):
        {"combined_score": 0.42,           # 0..1, pipeline/injection/score.py combined()
         "lines": [{"tag": "verified",   "content": "<the actual line>",   "line": 1},
                   {"tag": "injection",  "content": INJECTED_CONTENT,       "line": 4},
                   {"tag": "unverified", "content": SCAN_UNVERIFIED_CONTENT, "line": 2},
                   {"tag": "white_text", "content": WHITE_TEXT_CONTENT,     "line": 3}]}

Every entry carries a line number. Line numbers run across the whole document
(1..N, page after page), are unique and increase. Only `verified` carries real
text; every other tag carries its fixed macro, so withheld or attacking text
can't travel inside the message.

The macros below are the only place these strings are written. The JSON
Schemas in schemas/doc/ mirror these models; tests keep the two in step.
"""
from __future__ import annotations

import json
from enum import StrEnum
from typing import Annotated

from pydantic import BaseModel, ConfigDict, Field, StrictInt, model_validator

# ---- macros ----------------------------------------------------------------------
OCR_UNVERIFIED_CONTENT = "couldn't detect"   # OCR could not confirm the line
SCAN_UNVERIFIED_CONTENT = "unverified"       # the same line, as the detector reports it
WHITE_TEXT_CONTENT = "white text"            # OCR found hidden (white) text on the line
INJECTED_CONTENT = "injected"                # the detector judged the line an injection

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
    WHITE_TEXT = "white_text"


OCR_MACROS: dict[OcrTag, str] = {
    OcrTag.UNVERIFIED: OCR_UNVERIFIED_CONTENT,
    OcrTag.WHITE_TEXT: WHITE_TEXT_CONTENT,
}
SCAN_MACROS: dict[ScanTag, str] = {
    ScanTag.INJECTION: INJECTED_CONTENT,
    ScanTag.UNVERIFIED: SCAN_UNVERIFIED_CONTENT,
    ScanTag.WHITE_TEXT: WHITE_TEXT_CONTENT,
}

LineNo = Annotated[StrictInt, Field(ge=1)]
Content = Annotated[str, Field(min_length=1, max_length=MAX_LINE_CHARS)]


class _Strict(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True, strict=True)


def _check_content(tag, content: str, macros: dict) -> None:
    macro = macros.get(tag)
    if macro is not None and content != macro:
        raise ValueError(f"tag {tag.value!r} must carry {macro!r}")
    if macro is None and not content.strip():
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

    @model_validator(mode="after")
    def _content(self):
        _check_content(self.tag, self.content, OCR_MACROS)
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

    @model_validator(mode="after")
    def _content(self):
        _check_content(self.tag, self.content, SCAN_MACROS)
        return self


class ScanMessage(_Strict):
    combined_score: Annotated[float, Field(ge=0.0, le=1.0)]
    lines: list[ScanLine] = Field(max_length=MAX_LINES)

    @model_validator(mode="after")
    def _numbers(self):
        _check_numbers(self.lines)
        return self

    def verified_text(self) -> str:
        """The text the Q-LLM may read: verified lines only, in order."""
        return "\n".join(ln.content for ln in self.lines if ln.tag is ScanTag.VERIFIED)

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
    "SCAN_UNVERIFIED_CONTENT", "WHITE_TEXT_CONTENT", "OcrLine", "OcrMessage", "OcrTag",
    "ScanLine", "ScanMessage", "ScanTag", "parse_ocr", "parse_scan",
]
