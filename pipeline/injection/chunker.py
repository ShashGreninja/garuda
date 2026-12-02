"""Lines -> chunks by token budget (D94): the unit the web model scores.

Lives in the pipeline because the wallet must cut text exactly as the model's training data was
cut (training/web_injection imports it from here).

Rules:
  - a chunk is a run of whole lines; its text is the lines joined by newlines;
  - it grows until it reaches TARGET tokens and never passes MAX_TOKENS (the model's
    [CLS] and [SEP] included, so the lines get MAX_TOKENS - 2);
  - once it holds MIN_TOKENS, it ends just before a heading line ("#"), so a chunk is
    roughly one section;
  - neighbouring chunks share whole lines adding up to at most OVERLAP tokens (none when
    the last line alone is longer), so an attack on a boundary is whole in one chunk;
  - a short tail is not left on its own: the last chunk is grown backwards from the end;
  - a line longer than the budget is cut first (`split_long_lines`: at sentence ends,
    then at spaces, then anywhere), and each piece remembers its source line.

`count(text) -> int` counts tokens without special tokens. `token_counter()` builds it from
the model's tokenizer; tests pass a word counter.
"""
from __future__ import annotations

import re
from functools import lru_cache
from pathlib import Path
from typing import Callable, Sequence

TARGET = 384
MAX_TOKENS = 512
MIN_TOKENS = 128
OVERLAP = 64
SPECIAL = 2          # [CLS] and [SEP]
JOIN = 1             # the newline between two lines, counted as one token

Counter = Callable[[str], int]
_SENTENCE = re.compile(r"(?<=[.!?;:])\s+")


def token_counter(tokenizer_dir: str | Path) -> Counter:
    """Token count with the model's tokenizer (local files only), cached per text."""
    from transformers import AutoTokenizer
    tok = AutoTokenizer.from_pretrained(str(tokenizer_dir), local_files_only=True)

    @lru_cache(maxsize=200_000)
    def count(text: str) -> int:
        return len(tok(text, add_special_tokens=False)["input_ids"])
    return count


def is_heading(line: str) -> bool:
    return line.startswith("#")


def _cut(text: str, count: Counter, limit: int) -> list[str]:
    """Cut one text into pieces of at most `limit` tokens."""
    if count(text) <= limit:
        return [text]
    for pattern in (_SENTENCE, re.compile(r"\s+")):
        parts = [p for p in pattern.split(text) if p]
        if len(parts) > 1:
            pieces, cur = [], ""
            for p in parts:
                joined = f"{cur} {p}" if cur else p
                if count(joined) <= limit:
                    cur = joined
                    continue
                if cur:
                    pieces.append(cur)
                cur = p
            if cur:
                pieces.append(cur)
            if len(pieces) > 1:
                return [q for piece in pieces for q in _cut(piece, count, limit)]
    # no separator left: cut by characters, halving until each piece fits
    mid = len(text) // 2
    return _cut(text[:mid], count, limit) + _cut(text[mid:], count, limit)


def split_long_lines(lines: Sequence[str], count: Counter, max_tokens: int = MAX_TOKENS) -> list[tuple[str, int]]:
    """Lines -> (piece, source line index); every piece fits a chunk on its own."""
    limit = max_tokens - SPECIAL
    return [(piece, i) for i, line in enumerate(lines) for piece in _cut(line, count, limit)]


def chunk_lines(lines: Sequence[str], count: Counter, *, target: int = TARGET, max_tokens: int = MAX_TOKENS,
                min_tokens: int = MIN_TOKENS, overlap: int = OVERLAP) -> list[range]:
    """Index ranges into `lines` (each already short enough: see split_long_lines)."""
    n = len(lines)
    if n == 0:
        return []
    budget = max_tokens - SPECIAL
    cost = [count(t) + JOIN for t in lines]
    for i, c in enumerate(cost):
        if c - JOIN > budget:
            raise ValueError(f"line {i} has {c - JOIN} tokens; run split_long_lines first")

    def size(a: int, b: int) -> int:
        return sum(cost[a:b]) - JOIN

    chunks: list[range] = []
    start = 0
    while start < n:
        end, total = start, 0
        while end < n:
            if total + cost[end] - (JOIN if end == start else 0) > budget:
                break
            if end > start and total >= min_tokens and is_heading(lines[end]):
                break
            total += cost[end] - (JOIN if end == start else 0)
            end += 1
            if total >= target:
                break
        if end == n:
            if chunks and size(start, n) < min_tokens:
                # short tail: one last chunk grown backwards from the end instead
                s = n
                while s > 0 and size(s - 1, n) <= budget and size(s, n) < target:
                    s -= 1
                if s <= chunks[-1].start:      # the previous chunk and the tail fit together
                    chunks[-1] = range(chunks[-1].start, n)
                else:
                    chunks.append(range(s, n))
            else:
                chunks.append(range(start, n))
            break
        chunks.append(range(start, end))
        back, shared = end, 0
        while back - 1 > start and shared + cost[back - 1] <= overlap:
            back -= 1
            shared += cost[back]
        start = back
    return chunks


def chunk_text(lines: Sequence[str], r: range) -> str:
    return "\n".join(lines[i] for i in r)


__all__ = ["MAX_TOKENS", "MIN_TOKENS", "OVERLAP", "TARGET", "chunk_lines", "chunk_text", "is_heading",
           "split_long_lines", "token_counter"]
