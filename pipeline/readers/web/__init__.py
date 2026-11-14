"""Web input: PLACEHOLDER. Not built yet; nothing here fetches anything.

The plan (docs/pipeline/new/WEB-PLACEHOLDER.md): a URL the user typed becomes a
handle ($web1); the interpreter's `fetch_web(handle)` tool fetches and renders the
page, turns it into lines, runs the same prompt-injection scan as documents
(pipeline/injection/), and returns a DocRef of verified lines only, which the
Q-LLM reads with a P-LLM schema exactly like a document. The f0101_web_extract_and_detect_cpy_paste
branch has the extraction code to start from.

Until then `catalog.spec.TOOLS["fetch_web"].available` is False: the P-LLM is told
it can't read web pages, and the interpreter refuses `fetch_web` with E_WEB_UNSUPPORTED.
"""
from __future__ import annotations

from ...core.errors import PipelineError

AVAILABLE = False


def fetch_web(handle: str):  # pragma: no cover - placeholder
    raise PipelineError("E_WEB_UNSUPPORTED")


__all__ = ["AVAILABLE", "fetch_web"]
