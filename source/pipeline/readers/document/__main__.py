"""Child-process entry for document preparation: {"path", "level"} on stdin, one JSON line out.

    echo '{"path": "invoice.pdf", "level": "medium"}' | uv run python -m pipeline.readers.document
"""
from __future__ import annotations

from ...core.nodump import no_dump

no_dump()

import json
import sys

from ...core.security import logging as safe_logging
from .prepare import _blocked, prepare


def main() -> int:
    safe_logging.setup()
    try:
        job = json.loads(sys.stdin.read(100_000))
        result = prepare(job["path"], job.get("level", "medium"))
    except Exception as exc:  # noqa: BLE001 - never leak text, never crash without an answer
        result = _blocked("document", f"the document reader failed ({type(exc).__name__})")
    sys.stdout.write(json.dumps(result, separators=(",", ":")) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
