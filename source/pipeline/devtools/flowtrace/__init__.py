"""flowtrace: log what every part of the system sends the next one, in a real run.

    FLOWTRACE=1 wallet ...        # the wallet forwards it to the pipeline (dev mode only)
    uv run python -m flowtrace    # open the report of the latest run

Add logging for new code (see registry.py): `@trace("stage")`, `point(...)`, or `watch("module:fn", "stage")`.
"""
from __future__ import annotations

import importlib
import pkgutil
import sys

from . import core, registry
from .core import STAGES, disable, emit, enabled
from .registry import INTERPRETER, PIPELINE, hook, point, trace, watch, watch_all

__all__ = ["INTERPRETER", "PIPELINE", "STAGES", "disable", "emit", "enabled", "hook", "install", "point", "trace",
           "watch", "watch_all"]

_installed: set[str] = set()


def install(role: str = PIPELINE) -> None:
    """Hook everything for this process. A no-op unless FLOWTRACE is set; safe to call twice."""
    if not core.enabled() or role in _installed:
        return
    if role == INTERPRETER and not core._CHILD_FILE:      # only a child the parent started for tracing
        return
    _installed.add(role)
    core.set_proc(role)
    from . import hooks
    for m in pkgutil.iter_modules(hooks.__path__):
        importlib.import_module(f"{hooks.__name__}.{m.name}")
    missing = registry.apply(role)
    for m in missing:
        print(f"flowtrace: cannot hook {m}", file=sys.stderr)
    emit("meta", f"flowtrace on ({role})", {"hooks": sum(role in h.roles for h in registry.HOOKS), "missing": missing})
