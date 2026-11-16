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


def main() -> int:
    safe_logging.setup()
    import os
    if os.environ.get("FLOWTRACE") and os.environ.get("FLOWTRACE_CHILD_FILE"):   # the parent runs in dev mode
        from ..devtools import flowtrace
        flowtrace.install("interpreter")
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
