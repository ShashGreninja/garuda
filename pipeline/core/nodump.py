"""prctl(PR_SET_DUMPABLE, 0) for the pipeline and every child it starts (PIPELINE-STDIO section 1).

exec makes a process dumpable again, so each entry point calls `no_dump()` first.
"""
from __future__ import annotations

import ctypes
import sys


def no_dump() -> None:
    """No other process of the user may attach to this one or read its memory."""
    if not sys.platform.startswith("linux"):
        return
    if ctypes.CDLL(None, use_errno=True).prctl(4, 0, 0, 0, 0) != 0:
        raise SystemExit("prctl(PR_SET_DUMPABLE, 0) failed")
