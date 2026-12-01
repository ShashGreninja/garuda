"""Child-process entry: one job JSON on stdin, one result JSON line on stdout.

    uv run python -m pipeline.interpreter < job.json

Logs go to stderr through the redacting logger. stdout carries only the result.
"""
from __future__ import annotations

from ..core.nodump import no_dump

no_dump()

import json
import sys

from ..core.security import logging as safe_logging
from .job import MAX_RESULT_BYTES, real_deps, run_job


# The interpreter child's own ceilings (security audit DR-INT-2): address space and CPU time,
# so a program or a parser can't take the machine's memory or spin forever. The parent's
# timeout still applies; these hold even if it doesn't fire.
MAX_ADDRESS_SPACE = 2 << 30
MAX_CPU_SECONDS = 120


def limit_resources() -> None:
    try:
        import resource
    except ImportError:          # not on this OS
        return
    for what, cap in ((resource.RLIMIT_AS, MAX_ADDRESS_SPACE), (resource.RLIMIT_CPU, MAX_CPU_SECONDS)):
        try:
            soft, hard = resource.getrlimit(what)
            new = cap if hard == resource.RLIM_INFINITY else min(cap, hard)
            if soft == resource.RLIM_INFINITY or soft > new:
                resource.setrlimit(what, (new, hard))
        except (ValueError, OSError):
            pass


def main() -> int:
    limit_resources()
    safe_logging.setup()
    import os
    if os.environ.get("FLOWTRACE_CHILD_FILE"):     # the parent runs in dev mode
        from ..devtools import install_flowtrace
        install_flowtrace("interpreter")
    raw = sys.stdin.read(2_000_000)
    try:
        job = json.loads(raw)
        if not isinstance(job, dict):
            raise ValueError
    except ValueError:
        print(json.dumps({"ok": False, "error": {"code": "E_INTERPRETER", "message": "bad job", "memory": "bad job", "line": 0}}))
        return 0
    result = run_job(job, real_deps)
    text = json.dumps(result, separators=(",", ":"))
    if len(text) > MAX_RESULT_BYTES:
        text = json.dumps({"ok": False, "error": {"code": "E_INTERPRETER", "message": "result too large",
                                                  "memory": "result too large", "line": 0}})
    sys.stdout.write(text + "\n")
    sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
