"""Where a reader value came from in the document: plain code, never the model.

The Q-LLM only copies values. After a candidate passes validation, this module
looks the address and the amount (with its unit) up in the document's scan lines
(doc.scan_lines, the injection detector's output) and decides, per field:

- verified:   the value appears on lines that are all `verified` somewhere in the document;
- unverified: it appears only where an `image` OCR line takes part (nothing to check the
              OCR reading against) -> code UNVERIFIED_IMAGE_OCR (core/doc_contract.py) with
              those line and page numbers (at most MAX_REPORTED of each, lowest first);
- not found:  it can't be located on any line -> SourceNotFound (the caller drops the
              candidate: fail closed).

Placeholder lines (`ocr not detected`, `white text`, `injection detected`) hold no value,
so a match never lands on them. The same sanitizer the reader text went through is
applied per line, so offsets map back to the right line. Nothing here returns document
text: only line numbers, page numbers and the code.
"""
from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Sequence

from ...core.doc_contract import UNVERIFIED_CODES as CODES
from ...core.doc_contract import UNVERIFIED_IMAGE_OCR, LineOrigin, ScanLine, ScanTag
from ...core.security.vault import ADDRESS
from .sanitize import sanitize

MAX_REPORTED = 50            # schemas/engine/request.schema.json caps `lines` and `pages` at 50
UNIT_WORDS = {"wei": "wei", "gwei": "gwei", "ETH": r"eth|ether|ethers|Ξ"}


class SourceNotFound(ValueError):
    """The value could not be located on any document line."""


@dataclass(frozen=True)
class Unverified:
    code: int
    lines: tuple[int, ...]
    pages: tuple[int, ...]

    def as_payload(self, field: str) -> dict:
        return {"field": field, "code": self.code, "lines": list(self.lines), "pages": list(self.pages)}

    def describe(self, field: str) -> str:
        where = ", ".join(f"line {n}" for n in self.lines)
        pages = ", ".join(str(p) for p in self.pages)
        word = "page" if len(self.pages) == 1 else "pages"
        return f"{field}: {where} ({word} {pages}), code {self.code}: {CODES[self.code]}"


def amount_pattern(amount: str, unit: str) -> re.Pattern:
    """The amount immediately followed by its unit (the same grounding rule as the reader)."""
    return re.compile(rf"(?<![0-9.]){re.escape(amount)}(?![0-9.])\s*(?:{UNIT_WORDS[unit]})\b", re.IGNORECASE)


class _Index:
    def __init__(self, lines: Sequence[ScanLine]):
        self.lines = list(lines)
        parts, self.spans, pos = [], [], 0
        for ln in self.lines:
            text = sanitize(ln.content)[0]
            parts.append(text)
            self.spans.append((pos, pos + len(text)))
            pos += len(text) + 1                       # the "\n" between lines
        self.text = "\n".join(parts)

    def covered(self, start: int, end: int) -> list[ScanLine]:
        return [ln for ln, (a, b) in zip(self.lines, self.spans) if a < end and start < b]


def _judge(index: _Index, matches) -> Unverified | None:
    image: list[ScanLine] = []
    found = False
    for start, end in matches:
        lines = index.covered(start, end)
        if not lines:
            continue
        if all(ln.tag is ScanTag.VERIFIED for ln in lines):
            return None                                # one fully verified occurrence is enough
        if all(ln.tag is ScanTag.VERIFIED or (ln.tag is ScanTag.UNVERIFIED and ln.origin is LineOrigin.IMAGE)
               for ln in lines):
            found = True
            image += [ln for ln in lines if ln.tag is ScanTag.UNVERIFIED]
    if not found:
        raise SourceNotFound("the value could not be located on a document line")
    nums = sorted({ln.line for ln in image})[:MAX_REPORTED]
    pages = sorted({ln.page for ln in image})[:MAX_REPORTED]
    return Unverified(code=UNVERIFIED_IMAGE_OCR, lines=tuple(nums), pages=tuple(pages))


def locate(lines: Sequence[ScanLine], address: str, amount: str, unit: str) -> dict[str, Unverified]:
    """{"address": Unverified, "amount": Unverified} for the fields that came only from image
    OCR lines; verified fields are left out. Raises SourceNotFound if a value isn't on any line."""
    index = _Index(lines)
    addr = address.lower()
    found = {
        "address": [m.span() for m in ADDRESS.finditer(index.text) if m.group(0).lower() == addr],
        "amount": [m.span() for m in amount_pattern(amount, unit).finditer(index.text)],
    }
    out = {}
    for field, matches in found.items():
        verdict = _judge(index, matches)
        if verdict is not None:
            out[field] = verdict
    return out


__all__ = ["CODES", "SourceNotFound", "UNVERIFIED_IMAGE_OCR", "Unverified", "amount_pattern", "locate"]
