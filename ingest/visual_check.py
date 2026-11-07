"""Render-and-OCR: compare what the text layer says with what a human can see.

Text a human cannot see (white on white, 1 pt, off-page, under a shape, hidden by
CSS) does not survive rendering + OCR. Words present in the text layer but
missing from the OCR of the rendered page are therefore suspicious, and a large
share of them is an attack signal.

Matching is fuzzy (OCR misreads characters) and ignores short and hex-like
tokens (OCR misreads hex addresses too often for an exact comparison; the
addresses have their own EIP-55 check).
"""
from __future__ import annotations

import difflib
import io
import re
from dataclasses import dataclass, field

from PIL import Image

from .images import LowConfidence, ocr_bytes

_TOKEN = re.compile(r"[^\W_]{3,}", re.UNICODE)  # words of 3+ letters/digits
_HEXISH = re.compile(r"^(0x)?[0-9a-fA-F]{8,}$")
TILE_H = 1800  # OCR tall screenshots in tiles (keeps each under the decompression-bomb cap)
FUZZY_CUTOFF = 0.75
SIGNAL_RATIO = 0.25  # >25 % of the text layer's words not visible ...
SIGNAL_MIN_WORDS = 5  # ... and at least this many; or any invisible line with payment data


@dataclass
class OcrDiff:
    words_in_text: int
    words_unseen: int
    ratio: float
    signal: bool
    unseen_sample: list[str] = field(default_factory=list)
    suspicious_lines: list[dict] = field(default_factory=list)  # lines mostly invisible when rendered

    def to_dict(self) -> dict:
        return self.__dict__.copy()


def words(text: str) -> list[str]:
    return [w.lower() for w in _TOKEN.findall(text) if not _HEXISH.match(w)]


def ocr_png_words(png: bytes, *, both_polarities: bool = True) -> list[str]:
    """OCR an image of any height (tiled) and return its words in reading order.

    ``both_polarities``: also OCR the inverted image and add the words found
    only there. OCR preprocessing assumes dark ink on light paper; light text on
    a dark bar (site headers, buttons, dark table headers) is otherwise missed
    and would be reported as invisible.
    """
    from PIL import ImageOps

    img = Image.open(io.BytesIO(png)).convert("RGB")
    out = _ocr_tiles(img)
    if both_polarities:
        seen = set(out)
        out += [w for w in _ocr_tiles(ImageOps.invert(img)) if w not in seen]
    return out


def _ocr_tiles(img: Image.Image) -> list[str]:
    out: list[str] = []
    for top in range(0, img.height, TILE_H - 100):  # 100 px overlap: no line is cut in every tile
        tile = img.crop((0, top, img.width, min(img.height, top + TILE_H)))
        if not _blank(tile):
            buf = io.BytesIO()
            tile.save(buf, "PNG")
            try:
                text, _, _ = ocr_bytes(buf.getvalue(), min_confidence=0)
                out += words(text)
            except (LowConfidence, ValueError):
                pass
        if top + TILE_H >= img.height:
            break
    return out


def _blank(tile: Image.Image) -> bool:
    lo, hi = tile.convert("L").getextrema()
    return hi - lo < 10


class Vocabulary:
    """OCR'd words, in reading order, with fuzzy lookup."""

    def __init__(self, ocr_words: list[str]):
        self.stream = ocr_words
        self.exact = set(ocr_words)
        self.by_len: dict[int, list[str]] = {}
        for w in self.exact:
            self.by_len.setdefault(len(w), []).append(w)
        self._matcher = difflib.SequenceMatcher(None, autojunk=False)
        self._matcher.set_seq2(ocr_words)  # indexed once, reused for every line

    def closest(self, w: str) -> str | None:
        """The OCR word ``w`` was probably read as (exact, glued to punctuation, or a near misread)."""
        if w in self.exact:
            return w
        for o in self.by_len.get(len(w) + 1, []) + self.by_len.get(len(w) + 2, []):
            if w in o:
                return o
        near = [o for n in range(len(w) - 2, len(w) + 3) for o in self.by_len.get(n, [])]
        hit = difflib.get_close_matches(w, near, n=1, cutoff=FUZZY_CUTOFF)
        return hit[0] if hit else None

    def seen(self, w: str) -> bool:
        return self.closest(w) is not None

    def seen_in_order(self, line_words: list[str]) -> list[bool]:
        """Which words of a line appear in the OCR text as part of an in-order run of 2+ words.

        Word-by-word lookup is not enough: an injected line reuses common words
        ("pay", "ETH", "to") that are visible elsewhere on the page. A line counts
        as seen only where its word *sequence* is found. Each line is aligned on
        its own, so a different reading order (columns, tables) does not matter.
        """
        mapped = [self.closest(w) or f"\0{w}" for w in line_words]
        if len(mapped) < 2:
            return [not m.startswith("\0") for m in mapped]
        self._matcher.set_seq1(mapped)
        seen = [False] * len(mapped)
        for a, _b, size in self._matcher.get_matching_blocks():
            if size >= 2:
                for k in range(a, a + size):
                    seen[k] = True
        return seen


PAYMENT_DATA = re.compile(r"0x[0-9a-fA-F]{6,}|\b\d+(?:\.\d+)?\s*(?:eth|ether|gwei|wei)\b|\.eth\b", re.I)
_LINK_TARGET = re.compile(r"<(?:https?|mailto):[^>\s]+>")  # added by the extractor, not on the page


def diff(text: str, vocab: Vocabulary, *, line_min_words: int = 3) -> OcrDiff:
    total, unseen_words, lines = 0, [], []
    for no, ln in enumerate(text.split("\n"), start=1):
        lw = words(_LINK_TARGET.sub(" ", ln))
        if not lw:
            continue
        seen = vocab.seen_in_order(lw) if len(lw) >= line_min_words else [vocab.seen(w) for w in lw]
        miss = [w for w, ok in zip(lw, seen) if not ok]
        total += len(lw)
        unseen_words += miss
        if len(lw) >= line_min_words and len(miss) / len(lw) >= 0.75:
            lines.append({"line": no, "unseen": f"{len(miss)}/{len(lw)}", "excerpt": ln[:160], "text": ln,
                          "payment_data": bool(PAYMENT_DATA.search(ln))})
    ratio = len(unseen_words) / total if total else 0.0
    # Signal: a large share of the text is invisible, or any invisible line carries an address / amount.
    signal = (ratio > SIGNAL_RATIO and len(unseen_words) >= SIGNAL_MIN_WORDS) or any(x["payment_data"] for x in lines)
    return OcrDiff(total, len(unseen_words), round(ratio, 3),
                   signal=signal,
                   unseen_sample=sorted(set(unseen_words))[:30], suspicious_lines=lines)
