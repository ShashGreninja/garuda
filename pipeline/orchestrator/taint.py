"""Nothing untrusted reaches the P-LLM's memory (pipeline D127).

The P-LLM's conversation memory is replayed into its prompt, so it must never hold text from
a document, web page, paste or the Q-LLM. Error messages are code-written templates
(core/errors.py) and the validators that fill their details are written not to echo their
input; this module makes that a checked property instead of a convention, the way CaMeL and
FIDES check labels at the sink: before any memory line is kept, it is compared with every
untrusted text of the session and the turn, and a line that carries any of it is replaced by
its error code alone.
"""
from __future__ import annotations

import re

from ..interpreter.values import is_leaf, leaves

WINDOW = 24          # a run of untrusted text this long, found in a memory line, is a leak
SHORT = 6            # a whole untrusted value at least this long is checked as it is
_SPACE = re.compile(r"\s+")


def _norm(text: str) -> str:
    return _SPACE.sub(" ", text.casefold()).strip()


def untrusted_texts(documents: dict, result: dict | None = None) -> list[str]:
    """The readable lines of every document, page and paste, and every untrusted value the
    interpreter returned (requests, conditions, pick candidates)."""
    out: list[str] = []
    for d in (documents or {}).values():
        for ln in d.get("read") or []:
            text = ln.get("text") if isinstance(ln, dict) else None
            if isinstance(text, str) and text.strip():
                out.append(text)
    for req in (result or {}).get("requests") or []:
        for _, w in leaves(req.get("args")):
            opts = w.get("options") if "pick" in w else [w]
            for o in opts or []:
                if is_leaf(o) and o.get("p") == "untrusted" and isinstance(o.get("v"), (str, int, float)):
                    out.append(str(o["v"]))
    for g in ((result or {}).get("groups") or {}).values():
        for cand in g.get("candidates") or []:
            out.extend(str(v) for v in cand.values() if isinstance(v, (str, int, float)))
    return out


def leaks(text: str, untrusted: list[str]) -> bool:
    """Whether `text` carries any untrusted text: a whole value (6+ characters) or any 24-character
    run of a longer one, case and spacing folded."""
    low = _norm(text)
    for t in untrusted:
        n = _norm(t)
        if len(n) < SHORT:
            continue
        if len(n) <= WINDOW:
            if n in low:
                return True
            continue
        if any(n[i:i + WINDOW] in low for i in range(len(n) - WINDOW + 1)):
            return True
    return False


def safe_memory(text: str, untrusted: list[str], code: str = "", fallback: str | None = None) -> str:
    """`text`, or a code-written stand-in when it carries untrusted text: `fallback` if given,
    else the error code alone."""
    if not leaks(text, untrusted):
        return text
    from ..core import telemetry
    telemetry.count("ef_pipeline_memory_scrubbed_total", code=code or "none")
    if fallback is not None:
        return fallback
    return f"The request stopped ({code or 'error'}); its details held untrusted text and were left out. Nothing was sent."


__all__ = ["leaks", "safe_memory", "untrusted_texts"]
