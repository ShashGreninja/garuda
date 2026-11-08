"""Append-only, redacted audit trail (JSONL). Answers the judges' questions per request:

  what the model saw  -> masked prompt (no addresses/amounts), document hash, chunk count
  what it proposed    -> the validated plan JSON, Q-LLM records (refs + names)
  what the user authorised -> draft digest, binding answers (pass/fail only), output files
  what left the machine -> model host (loopback by default), web hosts fetched

Never written: raw document text, raw addresses typed by the user beyond the final payload,
keys, seed phrases. Every string passes through secrets.redact() as a last line of defence.
"""
from __future__ import annotations

import json
import time
import uuid
from pathlib import Path

from ..security.secrets import redact


def _clean(obj):
    if isinstance(obj, str):
        return redact(obj)
    if isinstance(obj, dict):
        return {str(k): _clean(v) for k, v in obj.items()}
    if isinstance(obj, (list, tuple)):
        return [_clean(v) for v in obj]
    return obj


def hash_id(h: str) -> str:
    """Digests and artifact hashes are logged as 16-hex prefixes: a full 64-hex string looks exactly like a
    private key, so the redactor (correctly) removes it. 64 bits is plenty to correlate log lines."""
    return f"h:{h[:16]}"


class Audit:
    def __init__(self, folder: Path | None, enabled: bool = True):
        self.enabled = enabled and folder is not None
        self.path = (folder / "audit.jsonl") if folder else None
        self.request_id = uuid.uuid4().hex[:12]
        self.events: list[dict] = []

    def new_request(self) -> str:
        self.request_id = uuid.uuid4().hex[:12]
        self.events = []
        return self.request_id

    def log(self, stage: str, **data) -> None:
        event = {"ts": round(time.time(), 3), "request": self.request_id, "stage": stage, **_clean(data)}
        self.events.append(event)
        if self.enabled:
            self.path.parent.mkdir(parents=True, exist_ok=True)
            with self.path.open("a", encoding="utf-8") as fh:
                fh.write(json.dumps(event, ensure_ascii=False) + "\n")
