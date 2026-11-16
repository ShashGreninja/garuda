"""Child-process entry for web pages: {"url", "level"} on stdin, one JSON line out.

    echo '{"url": "https://example.org/", "level": "medium"}' | uv run python -m pipeline.readers.web
"""
from __future__ import annotations

from ...core.nodump import no_dump

no_dump()

import json
import sys
from urllib.parse import urlsplit

from ...core.security import logging as safe_logging
from .prepare import prepare_web, unavailable


def main() -> int:
    safe_logging.setup()
    host = "the web page"
    try:
        job = json.loads(sys.stdin.read(100_000))
        host = urlsplit(job["url"]).hostname or host
        result = prepare_web(job["url"], job.get("level", "medium"))
    except Exception as exc:  # noqa: BLE001 - never leak text, never crash without an answer
        result = unavailable(host, f"the web reader failed ({type(exc).__name__})")
    sys.stdout.write(json.dumps(result, separators=(",", ":")) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
