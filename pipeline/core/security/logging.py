"""Logging that can't leak: a filter redacts secret-shaped text and addresses."""
from __future__ import annotations

import logging

from .secrets import redact
from .vault import ADDRESS


class RedactingFilter(logging.Filter):
    def filter(self, record: logging.LogRecord) -> bool:
        try:
            msg = record.getMessage()
        except Exception:  # noqa: BLE001 - a broken format string must not break logging
            msg = str(record.msg)
        msg = ADDRESS.sub("<address>", redact(msg))
        record.msg, record.args = msg, None
        return True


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
    return logger
