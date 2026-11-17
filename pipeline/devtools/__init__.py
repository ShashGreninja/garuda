"""Developer tools that are not part of the pipeline's behaviour (dev mode only)."""
from __future__ import annotations

import logging
import os
from importlib.util import find_spec

log = logging.getLogger("pipeline.devtools")
_OFF = ("", "0", "false", "no", "off")        # the same words the wallet reads as off (wallet/src/trace.rs)


def flowtrace_requested() -> bool:
    """FLOWTRACE is set to something that isn't an "off" word."""
    return os.environ.get("FLOWTRACE", "").strip().lower() not in _OFF


def install_flowtrace(*roles: str) -> bool:
    """Install the flowtrace hooks if tracing was asked for and the tool is present.

    Tracing is a dev aid: a missing or broken flowtrace never stops the pipeline, it only
    logs a warning (the wallet then shows no pipeline stages in the trace).
    """
    if not flowtrace_requested():
        return False
    if find_spec(f"{__name__}.flowtrace") is None:
        log.warning("FLOWTRACE is set but pipeline/devtools/flowtrace is not installed; tracing is off")
        return False
    try:
        from . import flowtrace
        flowtrace.install(*roles)
    except Exception:                          # noqa: BLE001 — tracing must never break a turn
        log.exception("flowtrace failed to install; tracing is off")
        return False
    return True
