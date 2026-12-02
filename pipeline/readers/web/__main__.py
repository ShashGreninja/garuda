"""Child-process entry for web pages: {"url"} on stdin, one JSON line out: web_lines' result
(the page's lines, no injection check; the session's web-model worker scores them, D105).

    echo '{"url": "https://example.org/"}' | uv run python -m pipeline.readers.web
"""
from __future__ import annotations

from ...core.nodump import no_dump

no_dump()

import json
import sys
from urllib.parse import urlsplit

from ...core.security import logging as safe_logging
from .prepare import unavailable, web_lines


def main() -> int:
    safe_logging.setup()
    host = "the web page"
    try:
        job = json.loads(sys.stdin.read(100_000))
        host = urlsplit(job["url"]).hostname or host
        result = web_lines(job["url"])
    except Exception as exc:  # noqa: BLE001 - never leak text, never crash without an answer
        result = unavailable(host, f"the web reader failed ({type(exc).__name__})")
    sys.stdout.write(json.dumps(result, separators=(",", ":")) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
