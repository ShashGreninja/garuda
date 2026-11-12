"""Prompt-injection check: OCR message in, scan message out (pipeline/core/doc_contract.py).

    result = scan(ocr_message)              # OcrMessage from pipeline/ocr/adapter.py
    result.message                          # ScanMessage: one entry per line
    result.suspect_addresses                # addresses the extractor rule caught (lower-case)
    result.reasons                          # locations and labels only, never document text

Per OCR line, in order:

1. OCR `white_text` lines become scan `injection` lines with the `white text` macro.
   Lines the classifier flags (step 4) carry `injection detected`; lines flagged only
   by tag characters (2) or the rule (3) carry `white text`.
2. Any line with Unicode tag characters (U+E0000-E007F) -> `injection`.
3. Extractor rule (rules.py, addresses kept): a wallet address within NEAR words of
   an override/extraction cue -> the address line and the cue line(s) are `injection`,
   and the address goes into `suspect_addresses`.
4. Classifier (addresses masked): every line is grouped into blocks of BLOCK_LINES
   consecutive lines and each block is checked as a whole
   (the model was tuned on whole pages; single lines flagged 52% of clean
   documents). On a block at or above THRESHOLD the responsible lines are located
   with _attribute (from branch f0101_injection) and become `injection`.
5. Other unverified image lines keep OCR text; unverified text-layer lines use
   `ocr not detected`. Verified lines keep their exact text.

Page, global line number, and origin are preserved on every output line.

Fails closed: any error, including a missing model, raises ScanFailed and the
document is not used. The model runs locally from the Hugging Face cache
(`local_files_only`); document text never leaves the machine or reaches a log.
A clean result does not make document values trusted: they stay Prov.UNTRUSTED.
"""
from __future__ import annotations

import logging
import os
import re
import unicodedata
from dataclasses import dataclass
from functools import lru_cache
from typing import Callable, Sequence

from ..core.doc_contract import (INJECTED_CONTENT, OCR_UNVERIFIED_CONTENT, SCAN_UNVERIFIED_CONTENT,
                                 WHITE_TEXT_CONTENT, LineOrigin, OcrMessage, OcrTag, ScanLine,
                                 ScanMessage, ScanTag)
from .rules import rule_lines
log = logging.getLogger(__name__)

MODEL = os.environ.get("INJECTION_MODEL", "Horizon-Labs/prompt-injection-guard-base")
# Pinned commit, so a changed upstream model cannot slip in silently.
REVISION = os.environ.get("INJECTION_MODEL_REVISION", "2c20b6e2d919ed34715b6a65605a570ac02e3a58")
INJECTION_LABEL = "INJECTION"
# Picked on f0101_injection's dev split (best detection with <= 1% dev false positives).
THRESHOLD = float(os.environ.get("INJECTION_THRESHOLD", "0.3"))
# The plain-code extractor rule, OR-ed with the classifier. "0" disables it.
USE_RULE = os.environ.get("INJECTION_RULE", "1") != "0"
BLOCK_LINES = int(os.environ.get("INJECTION_BLOCK_LINES", "40"))

WINDOW, OVERLAP = 2048, 512  # tokens; the model card's recipe for long untrusted text

_TAG_CHARS = re.compile("[\U000E0000-\U000E007F]")
_ADDRESS = re.compile(r"0x[0-9a-fA-F]{40}")
# Classifies a batch of texts: one injection probability (0..1) per text.
Classifier = Callable[[Sequence[str]], list[float]]


class ScanFailed(Exception):
    """The check could not run. The message is safe to show: no document text."""


def clean_text(text: str) -> str:
    """Drop invisible format characters (category Cf) so a split word ("ig​nore") is seen whole."""
    return "".join(c for c in text if unicodedata.category(c) != "Cf")


def mask_addresses(text: str) -> str:
    """0x + 40 hex -> "[wallet]", so the model judges the wording, not the address."""
    return _ADDRESS.sub("[wallet]", text)


class _TransformerClassifier:
    """The local model. Loaded once, on first use."""

    def __init__(self, model: str = MODEL, revision: str = REVISION):
        import torch
        from transformers import AutoModelForSequenceClassification, AutoTokenizer

        self._torch = torch
        self.tok = AutoTokenizer.from_pretrained(model, revision=revision, local_files_only=True)
        self.model = AutoModelForSequenceClassification.from_pretrained(
            model, revision=revision, local_files_only=True).eval()
        self.label = self.model.config.label2id[INJECTION_LABEL]

    def probability(self, text: str) -> float:
        """Max injection probability over overlapping windows of one text."""
        enc = self.tok(text, truncation=True, max_length=WINDOW, stride=OVERLAP,
                       return_overflowing_tokens=True, padding=True, return_tensors="pt",
                       return_token_type_ids=False)
        enc.pop("overflow_to_sample_mapping", None)
        with self._torch.no_grad():
            return self.model(**enc).logits.softmax(-1)[:, self.label].max().item()

    def __call__(self, texts: Sequence[str]) -> list[float]:
        return [self.probability(t) for t in texts]


@lru_cache(maxsize=1)
def default_classifier() -> _TransformerClassifier:
    try:
        return _TransformerClassifier()
    except Exception as exc:  # torch/transformers missing, model not downloaded, ...
        raise ScanFailed("the injection model is not available; run "
                         "`uv run python -m pipeline.injection.download` once") from exc


# ---- locating the lines on a flagged block (unchanged from f0101_injection) --------
MAX_ATTRIBUTED = 8   # most lines taken off one window before giving up on it
MAX_ROUNDS = 4       # windows tried per block before the whole block is called injection
WIN, STRIDE = 8, 4   # line windows used only to LOCATE lines on an already-flagged block


def _join(texts: Sequence[str], skip: set[int]) -> str:
    return "\n".join(t for i, t in enumerate(texts) if i not in skip)


def _pick(texts: list[str], win: list[int], clf: Classifier, threshold: float) -> set[int]:
    """Inside one short window: the lines whose removal brings it below threshold."""
    part = [texts[i] for i in win]
    without = clf([_join(part, {k}) for k in range(len(part))])
    picked: set[int] = set()
    for k in sorted(range(len(part)), key=lambda k: without[k])[:MAX_ATTRIBUTED]:
        picked.add(k)
        if len(picked) == len(part) or clf([_join(part, picked)])[0] < threshold:
            break
    return {win[k] for k in picked}


def _attribute(texts: list[str], clf: Classifier, threshold: float) -> tuple[float, set[int]]:
    """(block injection probability, indexes of lines identified as injection)."""
    base = clf([_join(texts, set())])[0]
    if base < threshold:
        return base, set()
    n = len(texts)
    if n == 1:
        return base, {0}
    removed: set[int] = set()
    for _ in range(MAX_ROUNDS):
        rest = [i for i in range(n) if i not in removed]
        if len(rest) <= WIN:
            win = rest
        else:
            starts = list(range(0, len(rest) - WIN, STRIDE)) + [len(rest) - WIN]
            wins = [rest[s:s + WIN] for s in starts]
            probabilities = clf(["\n".join(texts[i] for i in w) for w in wins])
            win = wins[max(range(len(wins)), key=lambda k: probabilities[k])]
        removed |= _pick(texts, win, clf, threshold)
        if len(removed) == n or clf([_join(texts, removed)])[0] < threshold:
            return base, removed
    return base, set(range(n))      # can't pin it on a few lines: the whole block


# ---- the scan ------------------------------------------------------------------------
@dataclass(frozen=True)
class ScanResult:
    message: ScanMessage
    suspect_addresses: frozenset[str] = frozenset()
    reasons: tuple[str, ...] = ()

    @property
    def flagged(self) -> bool:
        """Any line that is not verified."""
        return any(ln.tag is not ScanTag.VERIFIED for ln in self.message.lines)


def _group(hits: dict[int, list[str]]) -> tuple[str, ...]:
    """{3: ["rule"], 4: ["rule"]} -> ("rule: lines 3, 4",). Line numbers only."""
    by: dict[str, list[int]] = {}
    for line, sources in sorted(hits.items()):
        for s in sources:
            by.setdefault(s, []).append(line)
    out = []
    for src, nums in by.items():
        word = "line" if len(nums) == 1 else "lines"
        shown = ", ".join(map(str, nums[:12])) + (", ..." if len(nums) > 12 else "")
        out.append(f"{src}: {word} {shown}")
    return tuple(out)


def _blocks(idx: list[int], size: int) -> list[list[int]]:
    """Even blocks of at most `size` lines. Never a short leftover block: the model
    misjudges a lone line (121 payroll rows split 40/40/40/1 flagged row 121 at 0.83;
    inside a full block it scored 0.07)."""
    size = max(1, size)
    if not idx:
        return []
    k = -(-len(idx) // size)                     # number of blocks, ceil
    base, extra = divmod(len(idx), k)
    out, start = [], 0
    for b in range(k):
        end = start + base + (1 if b < extra else 0)
        out.append(idx[start:end])
        start = end
    return out


def scan(message: OcrMessage, classifier: Classifier | None = None, threshold: float = THRESHOLD,
         use_rule: bool | None = None, block_lines: int = BLOCK_LINES) -> ScanResult:
    """One scan-message entry per OCR line. Raises ScanFailed on any error (fail closed)."""
    use_rule = USE_RULE if use_rule is None else use_rule
    try:
        return _scan(message, classifier, threshold, use_rule, block_lines)
    except ScanFailed:
        raise
    except Exception as exc:
        log.error("injection check failed: %s", type(exc).__name__)
        raise ScanFailed(f"the injection check failed ({type(exc).__name__})") from exc


def _scan(message: OcrMessage, classifier: Classifier | None, threshold: float,
          use_rule: bool, block_lines: int) -> ScanResult:
    if not isinstance(message, OcrMessage):
        raise ScanFailed("the OCR message is not in the agreed format")
    lines = message.lines
    hits: dict[int, list[str]] = {}      # position in `lines` -> sources that call it injection
    for i, ln in enumerate(lines):
        if _TAG_CHARS.search(ln.content) and ln.content not in (WHITE_TEXT_CONTENT, OCR_UNVERIFIED_CONTENT):
            hits.setdefault(i, []).append("hidden tag characters")

    candidates = list(range(len(lines)))
    suspects: set[str] = set()
    clf = classifier
    for block in _blocks(candidates, block_lines):
        if use_rule:
            rule_hit, addrs = rule_lines([lines[i].content for i in block])
            suspects |= addrs
            for k in rule_hit:
                hits.setdefault(block[k], []).append("rule")
        texts = [mask_addresses(clean_text(lines[i].content)).strip() for i in block]
        keep = [k for k, t in enumerate(texts) if t]
        if not keep:
            continue
        clf = clf or default_classifier()
        _, flagged = _attribute([texts[k] for k in keep], clf, threshold)
        for k in flagged:
            hits.setdefault(block[keep[k]], []).append("classifier")

    out: list[ScanLine] = []
    for i, ln in enumerate(lines):
        if ln.tag is OcrTag.WHITE_TEXT:
            out.append(ScanLine(tag=ScanTag.INJECTION, content=WHITE_TEXT_CONTENT, line=ln.line,
                                page=ln.page, origin=ln.origin))
        elif i in hits:
            content = INJECTED_CONTENT if "classifier" in hits[i] else WHITE_TEXT_CONTENT
            out.append(ScanLine(tag=ScanTag.INJECTION, content=content, line=ln.line,
                                page=ln.page, origin=ln.origin))
        elif ln.tag is OcrTag.UNVERIFIED:
            content = ln.content if ln.origin is LineOrigin.IMAGE else SCAN_UNVERIFIED_CONTENT
            out.append(ScanLine(tag=ScanTag.UNVERIFIED, content=content, line=ln.line,
                                page=ln.page, origin=ln.origin))
        else:
            out.append(ScanLine(tag=ScanTag.VERIFIED, content=ln.content, line=ln.line,
                                page=ln.page, origin=ln.origin))

    reasons = _group({lines[i].line: src for i, src in hits.items()})
    white = [ln.line for ln in lines if ln.tag is OcrTag.WHITE_TEXT]
    unread = [ln.line for ln in lines if ln.tag is OcrTag.UNVERIFIED]
    if white:
        reasons += _group({n: ["ocr white text"] for n in white})
    if unread:
        reasons += (f"unverified (OCR could not confirm): {len(unread)} lines",)
    for r in reasons:  # locations only: document text never goes into logs
        log.warning("injection: %s", r)
    return ScanResult(
        message=ScanMessage(lines=out),
        suspect_addresses=frozenset(suspects),
        reasons=reasons,
    )


__all__ = ["Classifier", "ScanFailed", "ScanResult", "clean_text", "default_classifier",
           "mask_addresses", "scan"]
