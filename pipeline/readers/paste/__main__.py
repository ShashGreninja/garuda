"""Child-process entry for pastes: {"text", "handle"} on stdin, one JSON line out: paste_lines'
result (the paste's lines, no injection check; the session's web-model worker scores them, D105).

    echo '{"text": "a\\tb\\nc\\td", "handle": "$paste1"}' | uv run python -m pipeline.readers.paste
"""
from __future__ import annotations

from ...core.nodump import no_dump

no_dump()

import json
import sys

from ...core.security import logging as safe_logging
from ..document.prepare import _blocked
from .prepare import paste_lines


def main() -> int:
    safe_logging.setup()
    try:
        job = json.loads(sys.stdin.read(2_000_000))
        result = paste_lines(job["text"], job.get("handle", "$paste"))
    except Exception as exc:  # noqa: BLE001 - never leak text, never crash without an answer
        result = _blocked("pasted text", f"the paste reader failed ({type(exc).__name__})")
    sys.stdout.write(json.dumps(result, separators=(",", ":")) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
