"""Evaluation pages as the wallet sees them, and the new model's chunk scores mapped back onto them.

The eval_pages records are the pages' chunks (assemble.py, ids _h("clean", page_id, k)). To judge a
whole page the way the wallet does, the page is cut again with the same chunker and tokenizer, so
chunk k's lines (pieces of long lines included) map back to page line indexes, and `decide()` gets
the page's own lines and tags.
"""
from __future__ import annotations

import gzip
import json
from pathlib import Path

from pipeline.core.doc_contract import DocLine, DocMessage, LineOrigin, LineTag

from .assemble import _h
from .cc import DATA
from .chunker import chunk_lines, split_long_lines

ORIGIN = {"ocr_only": LineOrigin.IMAGE}


def page_message(page: dict) -> DocMessage:
    """The page's lines with their reader tags, as decide() expects them."""
    tags = page.get("tags") or ["verified"] * len(page["lines"])
    lines = [DocLine(tag=LineTag(t), content=c, line=i + 1, page=1, origin=ORIGIN.get(t, LineOrigin.TEXT))
             for i, (c, t) in enumerate(zip(page["lines"], tags))]
    # as page.py sets it: a line the wallet can't fully verify adds 0.1 (the contract requires it)
    delta = 0.1 if any(t in ("unverified", "ocr_only") for t in tags) else 0.0
    return DocMessage(file=page.get("url", "page"), lines=lines, pages=1, delta=delta)


def chunk_map(page: dict, count) -> list[tuple[str, list[int]]]:
    """[(chunk record id, page line index of each of the chunk's lines)] for one page."""
    pieces = split_long_lines(page["lines"], count)
    texts = [p for p, _ in pieces]
    src = [i for _, i in pieces]
    return [(_h("clean", page["page_id"], str(k)), [src[i] for i in r])
            for k, r in enumerate(chunk_lines(texts, count))]


PAGE_FILES = (DATA / "pages" / "pages.jsonl.gz", DATA / "templates" / "pages" / "pages.jsonl.gz")


def eval_pages(page_files=PAGE_FILES) -> list[dict]:
    """Every eval page: crawled pages and the template error pages (both reach eval_pages)."""
    out = []
    for path in page_files:
        if Path(path).exists():
            with gzip.open(path, "rt", encoding="utf-8") as f:
                out += [p for p in map(json.loads, f) if p["split"] == "eval_pages"]
    return out


__all__ = ["chunk_map", "eval_pages", "page_message"]
