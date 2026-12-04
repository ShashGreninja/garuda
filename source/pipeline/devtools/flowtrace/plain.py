"""Pipeline objects -> plain JSON, with secrets removed. Everything that is logged passes through here."""
from __future__ import annotations

import dataclasses
import enum
import re
from pathlib import Path
from typing import Any

MAX_STR = 100_000          # a longer string is cut (a document, a base64 attachment)
MAX_DEPTH = 12
# Keys whose value is never written. A bare `token` is allowed: the address vault's tokens are not secrets.
SECRET_KEY = re.compile(
    r"secret|passw|passphrase|api[_-]?key|authorization|bearer|private[_-]?key|mnemonic|seed[_-]?phrase"
    r"|(?:access|auth|id|refresh)[_-]?token|keystore_json"
    r"|^key$|[_-]key$",                # a bare `key` (a remote model's, an agent's), D124
    re.IGNORECASE,
)
REDACTED = "•••••• (redacted)"
_B64 = re.compile(r"^[A-Za-z0-9+/=_-]{400,}$")


def secret_key(k: Any) -> bool:
    return isinstance(k, str) and SECRET_KEY.search(k) is not None


def shorten(s: str) -> str:
    """Long strings cut, and every string through the log redaction (D124): key-shaped spans
    masked, URLs cut to scheme and host (an RPC key often sits in the path)."""
    try:
        from pipeline.core.security.secrets import redact_for_log
        s = redact_for_log(s)
    except Exception:  # noqa: BLE001 - not importable in every process: fall back to the key rules
        pass
    if _B64.match(s):
        return s[:40] + f"… ({len(s)} chars, base64)"
    if len(s) > MAX_STR:
        return s[:MAX_STR] + f"… ({len(s) - MAX_STR} more chars)"
    return s


def plain(v: Any, depth: int = 0) -> Any:
    """Readable, JSON-safe data. Never raises."""
    try:
        return _plain(v, depth)
    except Exception:  # noqa: BLE001 - a log line must never break a turn
        return repr(v)[:500]


def _plain(v: Any, depth: int) -> Any:
    if depth > MAX_DEPTH:
        return "…"
    if isinstance(v, str):
        return shorten(v)
    if v is None or isinstance(v, (bool, int, float)):
        return v
    if isinstance(v, (bytes, bytearray)):
        return f"<{len(v)} bytes>"
    if isinstance(v, Path):
        return str(v)
    if isinstance(v, enum.Enum):
        return _plain(v.value, depth + 1)
    try:
        from pipeline.interpreter.values import DocRef, Pick, Record, RecordChoice, Tracked
    except Exception:  # noqa: BLE001 - not importable in every process
        Tracked = Pick = Record = RecordChoice = DocRef = ()  # type: ignore[assignment]
    if Tracked and isinstance(v, Tracked):
        return {"value": _plain(v.value, depth + 1), "from": _prov(v)}
    if Pick and isinstance(v, Pick):
        return {"pick_group": v.group, "options": [_plain(o, depth + 1) for o in v.options]}
    if Record and isinstance(v, Record):
        return {"record_from": v.source, "tainted": v.tainted,
                "fields": {k: _plain(x, depth + 1) for k, x in v.fields.items()}}
    if RecordChoice and isinstance(v, RecordChoice):
        return {"choice_group": v.group, "candidates": [_plain(c, depth + 1) for c in v.candidates]}
    if DocRef and isinstance(v, DocRef):
        return {"handle": v.handle, "file": v.name, "tainted": v.tainted, "taint_reasons": list(v.taint_reasons),
                "injection_score": v.injection_score, "sha256": (v.sha256[:16] + "…") if v.sha256 else "",
                "verified_text": _plain(v.text, depth + 1)}
    if hasattr(v, "content") and hasattr(v, "type"):          # a LangChain message
        return {"role": v.type, "content": _plain(v.content, depth + 1)}
    if dataclasses.is_dataclass(v) and not isinstance(v, type):
        return {f.name: _plain(getattr(v, f.name), depth + 1) for f in dataclasses.fields(v)}
    if hasattr(v, "model_dump"):
        return _plain(v.model_dump(mode="json"), depth + 1)
    if isinstance(v, dict):
        return {str(k): (REDACTED if secret_key(k) and x not in (None, "", False) else _plain(x, depth + 1))
                for k, x in v.items()}
    if isinstance(v, (list, tuple, set, frozenset)):
        return [_plain(x, depth + 1) for x in v]
    return repr(v)[:2000]


def _prov(t) -> str:
    return {"literal": "written by the P-LLM", "config": "your config", "tool": "a trusted tool",
            "untrusted": f"UNTRUSTED: {t.source}{' (tainted)' if t.tainted else ''}"}.get(t.prov, t.prov)


def wire_view(wire: Any) -> Any:
    """The interpreter's wire JSON {"v","p","s","t"[,"l","r"]} -> {"value", "from"} for reading."""
    from pipeline.interpreter.values import is_leaf
    if is_leaf(wire):
        src = f"UNTRUSTED: {wire['s']}"
        if wire.get("l"):
            src += f" line {','.join(map(str, wire['l']))}"
        if wire.get("r"):
            src += f" ({wire['r']})"
        return {"value": wire["v"], "from": {"literal": "written by the P-LLM", "config": "your config",
                                             "tool": "a trusted tool"}.get(wire["p"], src)}
    if isinstance(wire, dict) and "pick" in wire:
        return {"pick_group": wire["pick"], "options": [wire_view(o) for o in wire["options"]]}
    if isinstance(wire, list):
        return [wire_view(w) for w in wire]
    if isinstance(wire, dict):
        return {k: wire_view(v) for k, v in wire.items()}
    return wire
