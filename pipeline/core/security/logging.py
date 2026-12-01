"""Logging that can't leak: a filter redacts secret-shaped text and addresses."""
from __future__ import annotations

import logging
import sys
import threading
import traceback

from .secrets import redact
from .vault import ADDRESS


def clean(text: str) -> str:
    return ADDRESS.sub("<address>", redact(text))


class RedactingFilter(logging.Filter):
    def filter(self, record: logging.LogRecord) -> bool:
        try:
            msg = record.getMessage()
        except Exception:  # noqa: BLE001 - a broken format string must not break logging
            msg = str(record.msg)
        # A traceback is formatted after filters run, so it went out unredacted (security audit
        # M4, pentest DR-LOG-3): format it here and redact it with the message.
        if record.exc_info:
            msg += "\n" + "".join(traceback.format_exception(*record.exc_info)).rstrip()
            record.exc_info = None
        if record.exc_text:
            msg += "\n" + record.exc_text
            record.exc_text = None
        if record.stack_info:
            msg += "\n" + record.stack_info
            record.stack_info = None
        record.msg, record.args = clean(msg), None
        return True


def _excepthook(kind, value, tb) -> None:
    """Uncaught exceptions reach stderr (the wallet's pipeline.log) redacted too."""
    sys.stderr.write(clean("".join(traceback.format_exception(kind, value, tb))))


def _thread_excepthook(args) -> None:
    if args.exc_type is SystemExit:
        return
    sys.stderr.write(clean("".join(traceback.format_exception(args.exc_type, args.exc_value, args.exc_traceback))))


def setup(level: int = logging.WARNING) -> logging.Logger:
    logger = logging.getLogger("pipeline")
    if not any(isinstance(f, RedactingFilter) for f in logger.filters):
        logger.addFilter(RedactingFilter())
    if not logger.handlers:
        handler = logging.StreamHandler()
        handler.addFilter(RedactingFilter())
        handler.setFormatter(logging.Formatter("%(levelname)s %(name)s: %(message)s"))
        logger.addHandler(handler)
    logger.setLevel(level)
    sys.excepthook = _excepthook
    threading.excepthook = _thread_excepthook
    return logger
