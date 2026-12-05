"""Logging that can't leak: a filter redacts secret-shaped text, URLs' paths and addresses.

`setup()` also puts a redacting wrapper on `sys.stderr` (D124), so a traceback Python prints
itself, a warning or a stray print in a child process can't put a key into `pipeline.log`
either. Telemetry's `OT ` and flowtrace's `FT ` lines are already built from allow-listed or
cleaned values, and pass unchanged. Bytes written to fd 2 below Python (a C library, a crash
handler) are not covered."""
from __future__ import annotations

import io
import logging
import sys
import threading

from .secrets import redact_for_log
from .vault import ADDRESS

PASS = ("OT ", "FT ")


def clean(text: str) -> str:
    return ADDRESS.sub("<address>", redact_for_log(text))


class RedactingFilter(logging.Filter):
    def filter(self, record: logging.LogRecord) -> bool:
        try:
            msg = record.getMessage()
        except Exception:  # noqa: BLE001 - a broken format string must not break logging
            msg = str(record.msg)
        record.msg, record.args = clean(msg), None
        # A traceback is formatted after the filters ran, from exc_info: redact it here instead (D124).
        if record.exc_info:
            try:
                record.exc_text = clean(logging.Formatter().formatException(record.exc_info))
            except Exception:  # noqa: BLE001
                record.exc_text = "<traceback withheld>"
            record.exc_info = None
        elif record.exc_text:
            record.exc_text = clean(record.exc_text)
        if record.stack_info:
            record.stack_info = clean(record.stack_info)
        return True


class RedactingStream(io.TextIOBase):
    """A text stream that writes whole lines, each through `clean` unless it is an OT/FT line."""

    def __init__(self, inner):
        self.inner = inner
        self._buf = ""
        self._lock = threading.Lock()

    def write(self, s: str) -> int:
        with self._lock:
            self._buf += s
            *lines, self._buf = self._buf.split("\n")
            for line in lines:
                self.inner.write((line if line.startswith(PASS) else clean(line)) + "\n")
        return len(s)

    def flush(self) -> None:
        with self._lock:
            if self._buf:
                self.inner.write(self._buf if self._buf.startswith(PASS) else clean(self._buf))
                self._buf = ""
            self.inner.flush()

    def fileno(self) -> int:
        return self.inner.fileno()

    def isatty(self) -> bool:
        return self.inner.isatty()

    @property
    def encoding(self):
        return getattr(self.inner, "encoding", "utf-8")


def guard_stderr() -> None:
    if not isinstance(sys.stderr, RedactingStream) and sys.stderr is not None:
        sys.stderr = RedactingStream(sys.stderr)


def setup(level: int = logging.WARNING) -> logging.Logger:
    guard_stderr()
    logger = logging.getLogger("pipeline")
    if not any(isinstance(f, RedactingFilter) for f in logger.filters):
        logger.addFilter(RedactingFilter())
    if not logger.handlers:
        handler = logging.StreamHandler()
        handler.addFilter(RedactingFilter())
        handler.setFormatter(logging.Formatter("%(levelname)s %(name)s: %(message)s"))
        logger.addHandler(handler)
    logger.setLevel(level)
    return logger
