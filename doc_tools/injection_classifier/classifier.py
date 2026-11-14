"""Injection classifier: line-tagged document in, same format out.

    from doc_tools import classify
    out = classify(doc)

Input (the format extract.py gives; any source works):
    {"file": "invoice.pdf", "ok": true, "delta": 0.0,
     "pages": [{"page": 1, "lines": [{"line": 1, "tag": "verified", "text": "..."}]}]}

Output: the same document, where every line that caused an injection gets
tag "injection" (its text is kept), and a new field "delta_dash" is added:
    1000                          if at least one injection line was found
    average chunk score (0..1)    otherwise
The input's "delta" (if there is one) is passed through unchanged.

How:
1. All lines of the document, in order, are cut into chunks of CHUNK_LINES
   lines that overlap by OVERLAP_LINES (the last chunk is aligned to the end,
   so there is no short leftover chunk).
2. Each chunk (its lines joined by newlines, wallet addresses replaced by
   "[wallet]" as in training) is scored by the model: the probability of the
   INJECTION label. The output keeps the original, unmasked text.
3. In a chunk scoring >= THRESHOLD, the responsible lines are found: every line
   is scored by how much the chunk's score drops without it, then lines are
   removed in that order until the chunk falls below THRESHOLD. Those lines are
   tagged "injection". If MAX_PICK lines are not enough, every line of the chunk
   is tagged (cannot be pinned on a few lines).
"""
from __future__ import annotations

import copy
import re
from functools import lru_cache
from pathlib import Path
from typing import Callable, Sequence

from .model_dir import MODEL_DIR     # doc_tools/models/injection_classifier (or $INJECTION_MODEL_DIR)
CHUNK_LINES = 40            # the model was trained on up to 40 consecutive lines
OVERLAP_LINES = 10          # lines shared by two neighbouring chunks
THRESHOLD = 0.5             # chunk score at or above this = injection (model card)
MAX_PICK = 8                # most lines blamed in one chunk before blaming all of it
INJECTION_DELTA = 1000.0
MAX_TOKENS, TOKEN_STRIDE = 1024, 256   # long chunks: overlapping token windows, max score

# Wallet addresses (also OCR-garbled: O for 0) are replaced by "[wallet]" in the text
# the MODEL sees, because it was trained that way (model card: mask_mode "ocr").
# Only the model input is masked; the output keeps every line's original text.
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
    """The check could not run (model missing, bad input, ...)."""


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
            f"injection model not available in {MODEL_DIR}; "
            "run `python -m doc_tools.injection_classifier.download` once") from exc


def chunks(n: int, size: int = CHUNK_LINES, overlap: int = OVERLAP_LINES) -> list[range]:
    """Line-index ranges covering 0..n-1, `size` long, neighbours sharing `overlap`."""
    if n <= 0:
        return []
    if n <= size:
        return [range(0, n)]
    step = max(1, size - overlap)
    starts = list(range(0, n - size, step)) + [n - size]
    return [range(s, s + size) for s in starts]


def _blame(texts: list[str], score: Scorer, threshold: float) -> set[int]:
    """Indexes (within the chunk) of the lines that make it score >= threshold."""
    if len(texts) == 1:
        return {0}
    without = score(["\n".join(t for j, t in enumerate(texts) if j != k)
                     for k in range(len(texts))])
    removed: set[int] = set()
    for k in sorted(range(len(texts)), key=lambda k: without[k])[:MAX_PICK]:
        removed.add(k)
        rest = "\n".join(t for j, t in enumerate(texts) if j not in removed)
        if not rest.strip() or score([rest])[0] < threshold:
            return removed
    return set(range(len(texts)))


def classify(doc: dict, scorer: Scorer | None = None, threshold: float = THRESHOLD) -> dict:
    """Tag the lines that cause an injection and add delta_dash (see module docstring)."""
    if not isinstance(doc, dict) or not isinstance(doc.get("pages"), list):
        raise ClassifierFailed("input is not in the {file, pages: [{page, lines}]} format")
    out = copy.deepcopy(doc)
    if out.get("ok") is False:
        return out
    lines = [ln for page in out["pages"] for ln in (page.get("lines") or [])
             if isinstance(ln.get("text"), str) and ln["text"].strip()]
    texts = [mask(ln["text"]) for ln in lines]          # model input only
    score = scorer or default_scorer()

    chunk_scores, flagged = [], set()
    for ch in chunks(len(texts)):
        part = [texts[i] for i in ch]
        s = score(["\n".join(part)])[0]
        chunk_scores.append(s)
        if s >= threshold:
            flagged |= {ch[k] for k in _blame(part, score, threshold)}

    for i in flagged:
        lines[i]["tag"] = "injection"
    # the input's own "delta" (if any) is left untouched
    if flagged:
        out["delta_dash"] = INJECTION_DELTA
    else:
        out["delta_dash"] = sum(chunk_scores) / len(chunk_scores) if chunk_scores else 0.0
    return out
