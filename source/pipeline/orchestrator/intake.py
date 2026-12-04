"""Split one user message into what was typed, what was pasted and which web pages it names.

Runs on the raw input, in code, before any model. Session.ingest then checks each paste
and web page (the same injection check and safety decision as documents) and masks the
rest for the P-LLM.

Pastes (segments from readers/paste/terminal.py, or a frontend):
  - a paste of text the user already typed (in this message, or in an earlier message of
    this conversation) counts as typed: it is not someone else's content;
  - a paste of at most PASTE_INLINE_MAX characters stays inline and is treated as typed
    (a pasted address or amount still works); it is not classified;
  - a longer paste becomes $pasteN: the message gets "[$pasteN: pasted text, N lines]" and
    the paste itself goes through the paste reader. Web addresses inside it are never fetched.

Web pages: every web address in the typed text (with inline pastes), with or without
https:// (readers/web/urls.py), becomes $webN; the same address twice gets one handle.
"""
from __future__ import annotations

import re
from dataclasses import dataclass, field

from ..readers.paste.terminal import Segment
from ..readers.web.urls import FoundUrl, find_urls

PASTE_INLINE_MAX = 160
_WS = re.compile(r"\s+")


@dataclass
class Intake:
    text: str                                                   # typed text, inline pastes, handles
    pastes: list[tuple[str, str]] = field(default_factory=list)  # ($pasteN, pasted text)
    urls: list[tuple[str, FoundUrl]] = field(default_factory=list)  # ($webN, the address), new ones only
    sources: dict[str, str] = field(default_factory=dict)       # $webN -> the address as typed


def _squash(s: str) -> str:
    return _WS.sub(" ", s).strip().lower()


def split_input(segments: list[Segment], earlier: list[str], *, paste_no: int, web_no: int,
                known_urls: dict[str, str]) -> Intake:
    """`earlier`: the user's earlier messages (raw). `paste_no` / `web_no`: handles used so far.
    `known_urls`: normalised URL -> its $webN from earlier messages (reused, not fetched again)."""
    typed_here = _squash(" ".join(s.text for s in segments if s.kind == "typed"))
    seen_before = [_squash(t) for t in earlier if t]
    parts: list[str] = []
    out = Intake(text="")
    for seg in segments:
        if seg.kind != "paste":
            parts.append(seg.text)
            continue
        text = seg.text.strip("\n")
        if not text.strip():
            continue
        sq = _squash(text)
        own = bool(sq) and (sq in typed_here or any(sq in t for t in seen_before))
        if own or len(text) <= PASTE_INLINE_MAX:
            parts.append(text)
            continue
        paste_no += 1
        handle = f"$paste{paste_no}"
        lines = sum(1 for ln in text.splitlines() if ln.strip())
        out.pastes.append((handle, text))
        parts.append(f" [{handle}: pasted text, {lines} line{'s' * (lines != 1)}] ")
    text = re.sub(r"[ \t]{2,}", " ", "".join(parts)).strip()

    pieces, last = [], 0
    fresh: dict[str, str] = {}
    for found in find_urls(text):
        handle = known_urls.get(found.url) or fresh.get(found.url)
        if handle is None:
            web_no += 1
            handle = f"$web{web_no}"
            fresh[found.url] = handle
            out.urls.append((handle, found))
        out.sources[handle] = found.raw
        pieces += [text[last:found.start], handle]
        last = found.end
    pieces.append(text[last:])
    out.text = "".join(pieces)
    return out


__all__ = ["Intake", "PASTE_INLINE_MAX", "split_input"]
