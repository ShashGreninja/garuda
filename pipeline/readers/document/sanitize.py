"""Normalise untrusted text before any model reads it.

NFKC folds look-alike characters; every format/control character except
newline and tab is removed. That strips zero-width characters and the Unicode
"tag" block (U+E0000-U+E007F) used to hide instructions. The count of removed
characters is returned so the caller can mark the document tainted.
"""
from __future__ import annotations

import unicodedata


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
