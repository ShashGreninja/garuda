"""Telemetry from inside the sandbox (reference/OBSERVABILITY.md).

The pipeline's Landlock sandbox can reach only port 443 and the local model, so it never sends
to the collector. With `EF_OTEL=1` (set by the wallet or `wallet-host` only while their own
telemetry is on) it prints one `OT <json>` line on stderr per finished span or metric update;
the front end reads that stderr and relays each line, after checking it against the same
allow-list (`policy-engine/telemetry/src/relay.rs`). Children (the interpreter) inherit the
variable and the parent's span through `EF_OTEL_PARENT`; the parent forwards their `OT` lines.

Only names, codes and counts are recorded: never the user's words, an address, an amount, a
document, a prompt or a model's reply. Text values are checked here too (`clean`), so a mistake
in a caller is redacted twice before anything leaves the machine.

While `EF_OTEL` is unset every function returns at once.
"""
from __future__ import annotations

import contextvars
import json
import os
import re
import secrets
import sys
import threading
import time
from contextlib import contextmanager
from typing import Iterator

PARENT_ENV = "EF_OTEL_PARENT"
REDACTED = "redacted"
_TEXT = re.compile(r"[A-Za-z0-9_.:/-]{0,96}")
_HEX_RUN = re.compile(r"[0-9A-Fa-f]{16,}")
_TRACEPARENT = re.compile(r"00-([0-9a-f]{32})-([0-9a-f]{16})-[0-9a-f]{2}")
_lock = threading.Lock()
_current: contextvars.ContextVar[tuple[str, str] | None] = contextvars.ContextVar("ef_otel_span", default=None)


def enabled() -> bool:
    return os.environ.get("EF_OTEL") == "1"


def clean(value: str) -> str:
    """The value rule of `allow.rs`: short, a small alphabet, no long hex run, no URL."""
    if _TEXT.fullmatch(value) and not _HEX_RUN.search(value) and "//" not in value:
        return value
    return REDACTED


def parse_traceparent(tp: str | None) -> tuple[str, str] | None:
    m = _TRACEPARENT.fullmatch(tp or "")
    if not m or set(m.group(1)) == {"0"} or set(m.group(2)) == {"0"}:
        return None
    return m.group(1), m.group(2)


def current() -> tuple[str, str] | None:
    """(trace id, span id) of the span this context is inside, else the parent process's."""
    return _current.get() or parse_traceparent(os.environ.get(PARENT_ENV))


def traceparent() -> str | None:
    cur = current()
    return f"00-{cur[0]}-{cur[1]}-01" if cur else None


def _emit(obj: dict) -> None:
    line = "OT " + json.dumps(obj, separators=(",", ":"), ensure_ascii=True) + "\n"
    try:
        with _lock:
            sys.stderr.write(line)
            sys.stderr.flush()
    except (OSError, ValueError):
        pass                            # telemetry never fails the work it describes


def _value(v):
    if isinstance(v, bool) or (isinstance(v, int) and abs(v) < 2**63):
        return v
    if isinstance(v, float) and v == v and abs(v) != float("inf"):
        return v
    return clean(str(v))


class Span:
    """A span being recorded; `set` and `code` add to it. Empty while telemetry is off."""

    def __init__(self, name: str, parent: tuple[str, str] | None):
        self.name = name
        self.trace = parent[0] if parent else secrets.token_hex(16)
        self.parent = parent[1] if parent else None
        self.span = secrets.token_hex(8)
        self.start = time.time_ns()
        self.attrs: dict = {}
        self.error = False

    def set(self, key: str, value) -> "Span":
        self.attrs[key] = _value(value)
        return self

    def code(self, code: str) -> "Span":
        self.set("result.code", code)
        self.error = code != "ok"
        return self

    def fail(self) -> "Span":
        self.error = True
        return self

    def finish(self) -> None:
        _emit({"k": "span", "name": self.name, "trace": self.trace, "span": self.span, "parent": self.parent,
               "start": self.start, "end": max(time.time_ns(), self.start), "attrs": self.attrs,
               "error": self.error})


class _Off:
    """What `span` yields while telemetry is off: every method does nothing."""

    def set(self, key, value):
        return self

    def code(self, code):
        return self

    def fail(self):
        return self


OFF = _Off()


@contextmanager
def span(name: str, traceparent_in: str | None = None, **attrs) -> Iterator[Span | _Off]:
    """A span around a block, a child of `traceparent_in` (another process's span) when it is
    valid, else of the current one. An exception marks it failed with the error's code
    (`PipelineError.code`) or `exception`, and is re-raised."""
    if not enabled():
        yield OFF
        return
    s = Span(name, parse_traceparent(traceparent_in) or current())
    for k, v in attrs.items():
        s.set(k, v)
    token = _current.set((s.trace, s.span))
    try:
        yield s
    except BaseException as exc:
        if "result.code" not in s.attrs:
            s.code(getattr(exc, "code", None) or "exception")
        raise
    finally:
        _current.reset(token)
        s.finish()


def count(name: str, value: int = 1, **labels) -> None:
    if enabled():
        _emit({"k": "count", "name": name, "labels": {k: clean(str(v)) for k, v in labels.items()},
               "value": int(value)})


def observe(name: str, seconds: float, **labels) -> None:
    if enabled():
        _emit({"k": "observe", "name": name, "labels": {k: clean(str(v)) for k, v in labels.items()},
               "value": float(seconds)})


def child_env(env: dict) -> dict:
    """`env` for a child process, with this context's span as its parent."""
    tp = traceparent()
    if enabled() and tp:
        return {**env, PARENT_ENV: tp}
    return env


def forward(stderr: str | None) -> None:
    """A child's `OT` lines (its captured stderr), passed on to the front end."""
    if not enabled() or not stderr:
        return
    for line in stderr.splitlines():
        if line.startswith("OT "):
            try:
                with _lock:
                    sys.stderr.write(line + "\n")
                    sys.stderr.flush()
            except (OSError, ValueError):
                return


__all__ = ["OFF", "Span", "child_env", "clean", "count", "current", "enabled", "forward", "observe",
           "parse_traceparent", "span", "traceparent"]
