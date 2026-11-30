"""Entry point: the MCP server on stdin/stdout.

    uv run python -I -m pipeline.mcp

Logs go to stderr through the redacting logger; stdout carries MCP messages only.
"""
from __future__ import annotations

from ..core.nodump import no_dump

no_dump()

from ..core.security import logging as safe_logging
from ..devtools import install_flowtrace
from .server import serve
from .tools import Harness


def main() -> int:
    safe_logging.setup()
    install_flowtrace()
    serve(Harness.from_env())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
