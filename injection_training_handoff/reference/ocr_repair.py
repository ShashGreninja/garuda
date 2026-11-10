"""Undo OCR letter/digit confusion inside wallet addresses, refereed by the EIP-55 checksum.

Measured on real Tesseract output of printed invoices and receipts: only 37% of
printed addresses came back exactly. The most common error by far is "0x" read
as "Ox" (letter O). A mangled address can't be extracted (a legitimate payment
stops), and the injection rule can't see it.

Repair, per candidate token "[0O][xX]" + 40 characters from hex plus O/o/I/l:
  prefix -> "0x"; O/o -> 0; I/l -> 1 (none of these letters are hex digits).
The result is accepted only if it is a valid address: mixed case with a correct
EIP-55 checksum, or all one case (no checksum to check). A token that fails is
left exactly as OCR produced it. This can't invent an address that isn't
printed; it only undoes confusions a human reader would undo.
"""
from __future__ import annotations

import re

from ..qllm.eth_address import has_checksum_casing, to_checksum_address

_CANDIDATE = re.compile(r"(?<![0-9A-Za-z])[0O][xX]([0-9a-fA-FOoIl]{40})(?![0-9A-Za-z])")
_MAP = str.maketrans({"O": "0", "o": "0", "I": "1", "l": "1"})


def _fix(m: re.Match) -> str:
    body = m.group(1).translate(_MAP)
    addr = "0x" + body
    if has_checksum_casing(addr) and to_checksum_address(addr) != addr:
        return m.group(0)          # checksum says this isn't the printed address: leave it
    return addr


def repair_addresses(text: str) -> str:
    return _CANDIDATE.sub(_fix, text)
