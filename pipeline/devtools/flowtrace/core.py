"""The event sink and the switch.

`FLOWTRACE=1` turns tracing on (dev mode only: serve.py installs it on a `dev` hello). Every event is
one JSON line. Where it goes:

- `FLOWTRACE_CHILD_FILE` (set by the parent for the interpreter child, read at start): that file, mode 0600;
- `FLOWTRACE_FILE`: that file (standalone runs and tests);
- otherwise stderr as `FT <json>`: the wallet keeps those lines in its trace file and the rest in
  `pipeline.log`.
"""
from __future__ import annotations

import json
import os
import threading
import time
from typing import Any

from .plain import plain

ENV = "FLOWTRACE"

# stage -> (name, what it shows). Add a stage with one line; the viewer picks it up.
STAGES: dict[str, tuple[str, str]] = {
    "user": ("You", "what you typed and what you were shown"),
    "wire": ("Wallet ⇄ pipeline", "every JSON line on the pipe"),
    "ingest": ("Ingest", "secret scan, address masking"),
    "context": ("Engine context", "what the engine told the P-LLM"),
    "pllm": ("P-LLM", "chat reply or program + schemas"),
    "agent": ("External agent", "a script from Claude Code, Codex or Antigravity over MCP, instead of the P-LLM"),
    "interpret": ("Interpreter", "the program, statement by statement"),
    "document": ("Document", "attach: extract, injection check, safety decision"),
    "qllm": ("Q-LLM", "quarantined extraction"),
    "intents": ("Intent calls", "requests queued by the program"),
    "gate": ("Release gate", "trust rules, final payloads"),
    "ui": ("Wallet questions", "what the pipeline asked you through the wallet"),
    "engine": ("Wallet ⇄ engine", "every message on engine.sock, both ways"),
    "result": ("Result", "what you were told"),
    "meta": ("Flowtrace", "the tracer itself"),
}

_enabled = os.environ.get(ENV, "").strip().lower() not in ("", "0", "false", "no", "off")
_proc = "pipeline"
# Read once, at start: only the interpreter child is started with it. The parent sets it later, around
# the child's run, and must keep writing to its own sink.
_CHILD_FILE = os.environ.get("FLOWTRACE_CHILD_FILE")
_lock = threading.Lock()
_fh = None
_fh_path = None


def enabled() -> bool:
    return _enabled


def disable() -> None:
    global _enabled
    _enabled = False


def set_proc(name: str) -> None:
    global _proc
    _proc = name


def _write(line: str) -> None:
    global _fh, _fh_path
    path = _CHILD_FILE or os.environ.get("FLOWTRACE_FILE")
    with _lock:
        if path:
            if _fh is None or _fh_path != path:
                _fh = open(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600), "a", encoding="utf-8")
                _fh_path = path
            _fh.write(line + "\n")
            _fh.flush()
        else:
            os.write(2, ("FT " + line + "\n").encode("utf-8", "replace"))


def emit(stage: str, title: str, data: Any = None, kind: str = "json", dir: str | None = None) -> None:
    """Record one event. Never raises, never blocks a turn on a bad value."""
    if not _enabled:
        return
    try:
        rec = {"ts": round(time.time(), 4), "proc": _proc, "stage": stage, "title": title, "kind": kind,
               "data": plain(data)}
        if dir:
            rec["dir"] = dir
        _write(json.dumps(rec, ensure_ascii=False, default=str, separators=(",", ":")))
    except Exception:  # noqa: BLE001 - tracing must never break the app
        pass


def forward(path: str) -> None:
    """Re-emit the events a child process wrote to `path` (they are already plain), then delete it."""
    try:
        with open(path, encoding="utf-8") as f:
            lines = [ln.rstrip("\n") for ln in f if ln.strip()]
    except OSError:
        return
    finally:
        try:
            os.unlink(path)
        except OSError:
            pass
    for ln in lines:
        if _enabled:
            try:
                _write(ln)
            except Exception:  # noqa: BLE001
                pass
