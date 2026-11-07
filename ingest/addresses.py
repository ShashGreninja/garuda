"""Find Ethereum addresses in extracted text and check them (EIP-55).

For OCR'd text, also repair the look-alike misreads that are unambiguous
because the misread character is not a hex digit at all:
``Ox`` -> ``0x``, ``O``/``o`` -> ``0``, ``l``/``I``/``|`` -> ``1``, and stray
spaces inside the address. Case is never "fixed": a wrong case is exactly what
the EIP-55 checksum detects, so it is reported instead.

Measured on the sample table images: every OCR misread that survived repair
failed the checksum (0 wrong-but-valid addresses in 12 runs). That is the
safety net; OCR'd addresses with an invalid checksum must not be paid without
the user confirming them.
"""
from __future__ import annotations

import re

from eth_utils import is_checksum_address

# 0x + 40 hex-ish characters, allowing single spaces and OCR look-alikes inside.
_OCR_CAND = re.compile(r"(?<![0-9A-Za-z])[0Oo][xX]((?:[0-9A-Fa-fOoIl|] ?){39}[0-9A-Fa-fOoIl|])(?![0-9A-Za-z])")
_ADDR = re.compile(r"(?<![0-9A-Za-z])0x[0-9a-fA-F]{40}(?![0-9A-Za-z])")
_NEAR = re.compile(r"(?<![0-9A-Za-z])[0Oo][xX](?:[^\s] ?){30,50}(?![0-9A-Za-z])")
_LOOKALIKE = str.maketrans("OoIl|", "00111")


def checksum_status(addr: str) -> str:
    if is_checksum_address(addr):  # some valid checksums are all-upper or all-lower by chance
        return "valid"
    body = addr[2:]
    if body == body.lower() or body == body.upper():
        return "no checksum (single case)"
    return "INVALID (misread or typo)"


def repair_ocr_text(text: str) -> tuple[str, list[dict]]:
    """Repair unambiguous look-alikes in address-like tokens; report every address found."""
    repairs: dict[str, str] = {}

    def fix(m: re.Match) -> str:
        fixed = "0x" + m.group(1).replace(" ", "").translate(_LOOKALIKE)
        if fixed != m.group(0):
            repairs.setdefault(fixed, m.group(0))
        return fixed

    text = _OCR_CAND.sub(fix, text)
    return text, check_addresses(text, repairs)


def check_addresses(text: str, repairs: dict[str, str] | None = None) -> list[dict]:
    repairs = repairs or {}
    out, seen = [], set()
    for a in _ADDR.findall(text):
        if a not in seen:
            seen.add(a)
            item = {"address": a, "checksum": checksum_status(a)}
            if a in repairs:
                item["ocr_raw"] = repairs[a]
            out.append(item)
    for tok in _NEAR.findall(text):  # address-like but wrong length/charset: report, never guess
        tok = tok.strip()
        if tok in seen or _ADDR.fullmatch(tok) or any(a in tok for a in seen):
            continue  # a good address followed by more words is not a malformed one
        seen.add(tok)
        out.append({"address": tok, "checksum": "MALFORMED (not 40 hex characters)"})
    return out
