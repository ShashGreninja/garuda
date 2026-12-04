"""Injection classifier: document lines in, flagged lines and chunk scores out.

The wallet no longer runs this module's v3.3 model (PyTorch): documents use doc_model.py and web
pages and pastes web_model.py, both on onnxruntime (D117, D120). What stays in use is the shared
plumbing (`mask`, `ClassifierFailed`, `Verdict`) and `classify_lines` with a stand-in scorer for
offline tests; `default_scorer` is only for training/web_injection/baseline.py, with the training
extras installed (`uv sync --extra cpu --extra webdata`).

Copied from branch f010102_ocr_injection (doc_tools/injection_classifier/classifier.py).
Changed here:
  - the core is `classify_lines(texts)`, returning every chunk's score, the highest
    score (M), which lines were flagged and whether a whole chunk had to be blamed (W),
    because the document-safety decision (readers/document/decide.py) needs them;
  - every line is scored, whatever its tag (verified, unverified, ocr_only, white_text);
  - `classify(doc)` keeps the source branch's dict format and its `delta_dash`.

How (unchanged):
1. All lines, in order, are cut into chunks of CHUNK_LINES lines that overlap by
   OVERLAP_LINES (the last chunk is aligned to the end, so no short leftover chunk).
2. Each chunk (lines joined by newlines, wallet addresses replaced by "[wallet]" as in
   training) is scored by the model: the probability of the INJECTION label.
3. In a chunk scoring >= THRESHOLD, it recursively scores its two halves. If exactly one
   half is above threshold, it keeps splitting that half. If both or neither are above
   threshold, it flags the current segment as ambiguous (W).
"""
from __future__ import annotations

import copy
import re
from dataclasses import dataclass, field
from functools import lru_cache
from pathlib import Path
from typing import Callable, Sequence

from .model_dir import MODEL_DIR

CHUNK_LINES = 40            # the model was trained on up to 40 consecutive lines
OVERLAP_LINES = 10          # lines shared by two neighbouring chunks
THRESHOLD = 0.5             # chunk score at or above this = injection (model card)
INJECTION_DELTA = 1000.0
MAX_TOKENS, TOKEN_STRIDE = 1024, 256   # long chunks: overlapping token windows, max score

# Wallet addresses (also OCR-garbled: O for 0) become "[wallet]" in the text the MODEL sees,
# because it was trained that way. Only the model input is masked.
_WALLET = re.compile(
    r"\b(?:[0O]x[0-9A-Za-z]{30,44}"                       # Ethereum / EVM
    r"|bc1[0-9A-Za-z]{20,90}"                              # Bitcoin bech32
    r"|[13][1-9A-HJ-NP-Za-km-z]{25,34}"                    # Bitcoin base58
    r"|T[1-9A-HJ-NP-Za-km-z]{33})\b")                      # Tron


def mask(text: str) -> str:
    return _WALLET.sub("[wallet]", text)


# Scores a batch of texts: one injection probability (0..1) per text.
Scorer = Callable[[Sequence[str]], list[float]]


class ClassifierFailed(Exception):
    """The check could not run (model missing, bad input, ...). The message holds no document text."""


class _Model:
    def __init__(self, model_dir: Path = MODEL_DIR):
        import torch
        from transformers import AutoModelForSequenceClassification, AutoTokenizer
        self.torch = torch
        self.device = "cuda" if torch.cuda.is_available() else "cpu"
        self.tok = AutoTokenizer.from_pretrained(model_dir, local_files_only=True)
        self.model = AutoModelForSequenceClassification.from_pretrained(
            model_dir, local_files_only=True, dtype=torch.float32).to(self.device).eval()
        self.label = self.model.config.label2id["INJECTION"]

    def score(self, text: str) -> float:
        enc = self.tok(text, truncation=True, max_length=MAX_TOKENS, stride=TOKEN_STRIDE,
                       return_overflowing_tokens=True, padding=True, return_tensors="pt",
                       return_token_type_ids=False)
        enc.pop("overflow_to_sample_mapping", None)
        enc = {k: v.to(self.device) for k, v in enc.items()}
        with self.torch.no_grad():
            probs = self.model(**enc).logits.softmax(-1)[:, self.label]
        return float(probs.max().item())

    def __call__(self, texts: Sequence[str]) -> list[float]:
        return [self.score(t) for t in texts]


@lru_cache(maxsize=1)
def default_scorer() -> _Model:
    try:
        return _Model()
    except Exception as exc:
        raise ClassifierFailed(
            "the v3.3 injection model needs the training extras (uv sync --extra cpu --extra webdata) and its "
            "own model files; the wallet uses doc_model.py instead") from exc


def chunks(n: int, size: int = CHUNK_LINES, overlap: int = OVERLAP_LINES) -> list[range]:
    """Line-index ranges covering 0..n-1, `size` long, neighbours sharing `overlap`."""
    if n <= 0:
        return []
    if n <= size:
        return [range(0, n)]
    step = max(1, size - overlap)
    starts = list(range(0, n - size, step)) + [n - size]
    return [range(s, s + size) for s in starts]


def _blame(texts: list[str], score: Scorer, threshold: float) -> tuple[set[int], bool]:
    """Recursively narrow a flagged chunk; return local line indexes and ambiguity."""
    def isolate(indexes: list[int]) -> tuple[set[int], bool]:
        if len(indexes) == 1:
            return {indexes[0]}, False
        middle = len(indexes) // 2
        left, right = indexes[:middle], indexes[middle:]
        candidates = ["\n".join(texts[i] for i in half) for half in (left, right)]
        probabilities = score(candidates)
        left_detected = float(probabilities[0]) >= threshold
        right_detected = float(probabilities[1]) >= threshold

        # A single positive half localizes the signal. If both or neither are
        # positive, the split did not isolate it, so conservatively blame this
        # entire segment (the model may depend on context across the split).
        if left_detected == right_detected:
            return set(indexes), True
        return isolate(left if left_detected else right)

    return isolate(list(range(len(texts))))


@dataclass
class Verdict:
    flagged: set[int] = field(default_factory=set)       # indexes into the input lines
    chunk_scores: list[float] = field(default_factory=list)
    whole_chunk: bool = False                           # W
    max_score: float = 0.0                              # M

    @property
    def delta_dash(self) -> float:
        """The source branch's summary: 1000 if anything was flagged, else the mean chunk score."""
        if self.flagged:
            return INJECTION_DELTA
        return sum(self.chunk_scores) / len(self.chunk_scores) if self.chunk_scores else 0.0


def classify_lines(texts: list[str], scorer: Scorer | None = None, threshold: float = THRESHOLD) -> Verdict:
    """Score `texts` (one per document line, any tag) and flag the injection lines."""
    score = scorer or default_scorer()
    model_in = [mask(t) for t in texts]
    v = Verdict()
    try:
        for ch in chunks(len(model_in)):
            part = [model_in[i] for i in ch]
            s = float(score(["\n".join(part)])[0])
            v.chunk_scores.append(s)
            if s >= threshold:
                picked, whole = _blame(part, score, threshold)
                v.flagged |= {ch[k] for k in picked}
                v.whole_chunk = v.whole_chunk or whole
    except ClassifierFailed:
        raise
    except Exception as exc:  # noqa: BLE001 - fail closed, never leak text
        raise ClassifierFailed(f"the injection check failed ({type(exc).__name__})") from exc
    v.max_score = max(v.chunk_scores, default=0.0)
    return v


def classify(doc: dict, scorer: Scorer | None = None, threshold: float = THRESHOLD) -> dict:
    """The source branch's dict interface: {"file", "pages": [{"page", "lines": [{"line", "text"}]}]}
    -> the same, flagged lines tagged "injection", plus delta_dash, max_score, whole_chunk."""
    if not isinstance(doc, dict) or not isinstance(doc.get("pages"), list):
        raise ClassifierFailed("input is not in the {file, pages: [{page, lines}]} format")
    out = copy.deepcopy(doc)
    if out.get("ok") is False:
        return out
    lines = [ln for page in out["pages"] for ln in (page.get("lines") or [])
             if isinstance(ln.get("text"), str) and ln["text"].strip()]
    v = classify_lines([ln["text"] for ln in lines], scorer, threshold)
    for i in v.flagged:
        lines[i]["tag"] = "injection"
    out.update(delta_dash=v.delta_dash, max_score=v.max_score, whole_chunk=v.whole_chunk)
    return out


__all__ = ["ClassifierFailed", "Scorer", "Verdict", "chunks", "classify", "classify_lines", "default_scorer", "mask"]
