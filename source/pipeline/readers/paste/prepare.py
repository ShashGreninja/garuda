"""Prepare pasted text: paste -> lines -> injection check -> safety decision.

The decision is the documents' (readers/document/prepare.py `prepare_message`: the same formula
and safety levels); the classifier is the web model (D106). The reader child
(`python -m pipeline.readers.paste`) cuts the lines (`paste_lines`); the session gets the web
model worker's verdict and calls `finish_paste`. Lines are scored with look-alike letters
folded, as the web model was trained.

Lines:
  - every non-empty line of the paste is a `verified` line (plain text: nothing is drawn
    that could disagree with it, as for a .txt attachment);
  - a line holding invisible characters (zero-width, bidi controls, Unicode tag characters)
    is `white_text`, with the hidden part made readable (tag characters decoded), exactly
    as for a .txt attachment (ocr/extract.py);
  - a paste that is a table (spreadsheet copy as TSV, CSV, a Markdown table, or columns
    aligned with spaces; detection from the source branch's ingest/paste.py) becomes a
    Markdown table, one line per row, so the Q-LLM reads it with its header.
"""
from __future__ import annotations

import csv
import hashlib
import json
import re

from ...core.doc_contract import MAX_LINE_CHARS, DocLine, DocMessage, LineOrigin, LineTag
from ..document.prepare import _blocked, prepare_message
from ..web.normalize import fold_homoglyphs

_MD_TABLE_SEP = re.compile(r"^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)*\|?\s*$")
_ALIGNED = re.compile(r"\s{2,}|\t")


def rows_if_table(text: str) -> list[list[str]] | None:
    """The paste as table rows when it is one (copied from the source branch)."""
    lines = [ln for ln in text.split("\n") if ln.strip()]
    if len(lines) < 2:
        return None
    if all(ln.strip().startswith("|") for ln in lines) and _MD_TABLE_SEP.match(lines[1]):
        return [[c.strip() for c in ln.strip().strip("|").split("|")] for ln in lines if not _MD_TABLE_SEP.match(ln)]
    if all("\t" in ln for ln in lines):
        rows = [ln.split("\t") for ln in lines]
        if len({len(r) for r in rows}) <= 2:
            return [[c.strip() for c in r] for r in rows]
    try:
        dialect = csv.Sniffer().sniff("\n".join(lines[:20]), delimiters=",;|")
        rows = list(csv.reader(lines, dialect))
        widths = [len(r) for r in rows]
        if min(widths) >= 2 and max(widths) - min(widths) == 0:
            return [[c.strip() for c in r] for r in rows]
    except csv.Error:
        pass
    split = [[c for c in _ALIGNED.split(ln.strip()) if c] for ln in lines]
    widths = [len(r) for r in split]
    common = max(set(widths), key=widths.count)
    if common >= 2 and widths.count(common) >= 0.8 * len(widths) and len(widths) == len(lines):
        return split if all(len(r) == common for r in split) else None
    return None


def _row(cells: list[str]) -> str:
    return "| " + " | ".join(c.replace("|", "\\|") for c in cells) + " |"


def paste_message(text: str, name: str) -> DocMessage:
    """Pasted text -> the document message (tagged, numbered lines)."""
    from ...ocr.extract import _reveal, _strip_invisible

    raw = [ln for ln in text.replace("\r\n", "\n").replace("\r", "\n").split("\n") if ln.strip()]
    cleaned = [_strip_invisible(ln)[0] for ln in raw]
    hidden = [_strip_invisible(ln)[1] > 0 for ln in raw]
    rows = rows_if_table("\n".join(cleaned))
    entries: list[tuple[str, LineTag]] = []
    if rows is not None and len(rows) == len(raw) - (1 if _MD_TABLE_SEP.match(cleaned[1]) else 0):
        sep_skipped = 1 if _MD_TABLE_SEP.match(cleaned[1]) else 0
        src = [i for i in range(len(raw)) if not (sep_skipped and i == 1)]
        width = max(len(r) for r in rows)
        for k, (i, r) in enumerate(zip(src, rows)):
            r = r + [""] * (width - len(r))
            entries.append((_reveal(raw[i]) if hidden[i] else _row(r),
                            LineTag.WHITE_TEXT if hidden[i] else LineTag.VERIFIED))
            if k == 0:
                entries.append(("| " + " | ".join(["---"] * width) + " |", LineTag.VERIFIED))
    else:
        entries = [(_reveal(ln) if h else c, LineTag.WHITE_TEXT if h else LineTag.VERIFIED)
                   for ln, c, h in zip(raw, cleaned, hidden)]
    lines: list[DocLine] = []
    for content, tag in entries:
        content = re.sub(r"[ \t]{2,}", " ", content).strip()
        for start in range(0, len(content), MAX_LINE_CHARS):
            part = content[start:start + MAX_LINE_CHARS].strip()
            if part:
                lines.append(DocLine(tag=tag, content=part, line=len(lines) + 1, page=1, origin=LineOrigin.TEXT))
    removed = sum(_strip_invisible(ln)[1] for ln in raw)
    return DocMessage(file=name, lines=lines, pages=1, delta=float(removed))


def paste_lines(text: str, handle: str) -> dict:
    """The paste as tagged lines, no injection check yet (the web model's worker scores them, D104)."""
    name = f"pasted text {handle}"
    if not text.strip():
        return _blocked(name, "the paste is empty")
    msg = paste_message(text, name)
    return {"ok": True, "stage": "lines", "name": name, "message": msg.model_dump(mode="json"),
            "classifier_input": [fold_homoglyphs(ln.content) for ln in msg.lines],   # as in training
            "extras": {"sha256": hashlib.sha256(text.encode("utf-8")).hexdigest()}}


def finish_paste(lines: dict, level: str, verdict) -> dict:
    """paste_lines' result and the web model's verdict on its `classifier_input` -> the prepared paste."""
    if not lines.get("ok"):
        return lines
    msg = DocMessage.model_validate_json(json.dumps(lines["message"]))
    out = prepare_message(msg, level, lines["name"], label="Pasted text", verdict=verdict)
    if out.get("ok"):
        out.update(kind="paste", path="", sha256=lines["extras"]["sha256"])
    return out


__all__ = ["finish_paste", "paste_lines", "paste_message", "rows_if_table"]
