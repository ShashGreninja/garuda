"""Normalise untrusted text before any model reads it.

NFKC folds look-alike characters; every format/control character except
newline and tab is removed. That strips zero-width characters and the Unicode
"tag" block (U+E0000-U+E007F) used to hide instructions. The count of removed
characters is returned so the caller can mark the document tainted.
"""
from __future__ import annotations

import unicodedata

from ...core.security.vault import MASK_TOKEN

FILE_NAME_MAX = 64


def clean_file_name(raw: str) -> str:
    """An attachment's file name is attacker-chosen (BUG-016): no control, format or bidi
    characters, nothing shaped like a mask token, bounded length."""
    text = unicodedata.normalize("NFKC", raw or "")
    text = "".join(c for c in text if not unicodedata.category(c).startswith("C"))
    text = MASK_TOKEN.sub("", text)
    text = " ".join(text.split())
    if len(text) > FILE_NAME_MAX:
        text = text[:FILE_NAME_MAX - 1] + "…"
    return text or "document"


def sanitize(text: str) -> tuple[str, int]:
    text = unicodedata.normalize("NFKC", text)
    out, removed = [], 0
    for ch in text:
        cat = unicodedata.category(ch)
        if ch in "\n\t":
            out.append(ch)
        elif cat in ("Cc", "Cf", "Co", "Cs", "Cn"):
            removed += 1
        elif cat in ("Zl", "Zp"):
            out.append("\n")
        elif cat == "Zs":
            out.append(" ")
        else:
            out.append(ch)
    lines = [" ".join(line.split()) for line in "".join(out).splitlines()]
    return "\n".join(lines).strip(), removed
