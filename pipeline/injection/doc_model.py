"""The document model (D117) in the wallet: line texts in, a Verdict for decide() out.

It replaces v3.3 (classifier.py's `classify_lines`, PyTorch, halving) on the document path. It is
v3.3's encoder fine-tuned with the web model's recipe (D95) with two outputs, each with a chunk
head and a per-line head:
  INJECTION       text aimed at the AI reader (the D85/D89 rule)
  PAYMENT_CHANGE  text saying money the reader pays should go to a wallet or account other than
                  the usual, earlier or printed one (an address-change notice, a one-off redirect)
The wallet uses them as ONE signal: a line either output marks is flagged as an injection line
(withheld, counted in I), so decide() and everything after it are unchanged. There is no separate
payment-change tag.

How it reads a document is the web model's (web_model.py): addresses -> [wallet], the
token-budget chunker, one int8 ONNX pass per chunk, a line's logit is the mean of its tokens'
line-head logits, probabilities are sigmoid(logit / T) with the calibrated temperatures, a line's
probability is the highest over the chunks holding it.
  flagged  lines whose INJECTION probability reaches the level's line threshold, or whose
           PAYMENT_CHANGE probability reaches change_line_threshold
  W        a chunk reaching chunk_threshold with no line reaching the level's line threshold
           (INJECTION only, as measured)
The line threshold depends on the safety level (D140): `level_line_threshold` in calibration.json
holds one per level (easy, medium, hard); `line_threshold` is used when no level is given.
  blamed   for each W chunk, its line with the highest INJECTION probability (D140): withheld
           without counting in I, so W stays one finding (decide()'s per-level W term)
  M        the highest INJECTION chunk probability (m_cutoff passed to decide())
No torch is imported: only onnxruntime and tokenizers. Fails closed with text-free messages.
"""
from __future__ import annotations

import bisect
import json
from dataclasses import dataclass, field
from functools import lru_cache
from pathlib import Path
from typing import Sequence

import numpy as np

from .chunker import MAX_TOKENS, chunk_lines, split_long_lines
from .classifier import ClassifierFailed, mask
from .model_dir import MODEL_DIR
from .web_model import CALIBRATION_KEYS, MODEL_FILE, WebVerdict, _sigmoid

DOC_CALIBRATION_KEYS = CALIBRATION_KEYS + ("T_change", "change_line_threshold", "level_line_threshold")
LEVELS = ("easy", "medium", "hard")


@dataclass
class DocVerdict(WebVerdict):
    blamed: set[int] = field(default_factory=set)   # top line of each W chunk: withheld, not counted (D140)
OUTPUTS = ("inj_chunk_logits", "inj_token_line_logits", "chg_chunk_logits", "chg_token_line_logits")


class DocModel:
    def __init__(self, folder: Path = MODEL_DIR, threads: int = 4):
        try:
            import onnxruntime as ort
            from tokenizers import Tokenizer
            folder = Path(folder)
            self.cal = json.loads((folder / "calibration.json").read_text())
            missing = [k for k in DOC_CALIBRATION_KEYS if k not in self.cal]
            if missing:
                raise ValueError(f"calibration.json lacks {missing}")
            per_level = self.cal["level_line_threshold"]
            if not (isinstance(per_level, dict) and set(per_level) == set(LEVELS)
                    and all(isinstance(v, (int, float)) and 0 < v <= 1 for v in per_level.values())):
                raise ValueError("calibration.json has a bad level_line_threshold")
            self.tok = Tokenizer.from_file(str(folder / "tokenizer.json"))
            self.tok.enable_truncation(MAX_TOKENS)
            opts = ort.SessionOptions()
            opts.intra_op_num_threads = threads
            self.session = ort.InferenceSession(str(folder / MODEL_FILE), opts, providers=["CPUExecutionProvider"])
            names = tuple(o.name for o in self.session.get_outputs())
            if names != OUTPUTS:
                raise ValueError("the model's outputs are not the document model's")
        except Exception as exc:  # noqa: BLE001 - a missing or broken install; the message holds no text
            raise ClassifierFailed(f"the document model is not installed or is damaged ({type(exc).__name__}); "
                                   "run `uv run python -m pipeline.injection.download` once") from exc
        self._count = lru_cache(maxsize=50_000)(lambda t: len(self.tok.encode(t, add_special_tokens=False).ids))

    def _chunk(self, lines: list[str]) -> tuple[float, list[float | None], list[float | None]]:
        """(INJECTION chunk logit, INJECTION line logit or None per line, CHANGE line logit or None per line)."""
        text = "\n".join(lines)
        starts, pos = [], 0
        for ln in lines:
            starts.append(pos)
            pos += len(ln) + 1
        enc = self.tok.encode(text)
        ids = np.asarray(enc.ids, dtype=np.int64)
        line_of = np.full(len(ids), -1)
        for k, (s, e) in enumerate(enc.offsets):
            if s != e and text[s:e].strip() and enc.special_tokens_mask[k] == 0:
                line_of[k] = bisect.bisect_right(starts, s) - 1
        inj_chunk, inj_tok, _chg_chunk, chg_tok = self.session.run(
            None, {"input_ids": ids[None, :], "attention_mask": np.ones((1, len(ids)), dtype=np.int64)})
        inj, chg = [], []
        for i in range(len(lines)):
            sel = line_of == i
            inj.append(float(inj_tok[0][sel].mean()) if sel.any() else None)
            chg.append(float(chg_tok[0][sel].mean()) if sel.any() else None)
        return float(inj_chunk[0, 1] - inj_chunk[0, 0]), inj, chg

    def line_threshold(self, level: str | None) -> float:
        """The INJECTION line threshold for a safety level (D140); `line_threshold` without one."""
        if level is None:
            return self.cal["line_threshold"]
        if level not in LEVELS:
            raise ClassifierFailed("the document check failed (unknown safety level)")
        return self.cal["level_line_threshold"][level]

    def verdict(self, texts: Sequence[str], level: str | None = None) -> DocVerdict:
        """Score one document. `texts`: one per line, as the reader extracted them. `level`: the
        safety level whose line threshold applies (D140)."""
        cal = self.cal
        lt = self.line_threshold(level)
        if not texts:
            return DocVerdict(m_cutoff=cal["m_cutoff"])
        try:
            pieces = split_long_lines([mask(t) for t in texts], self._count)
            piece_text = [p for p, _ in pieces]
            source = [i for _, i in pieces]
            line_p = [0.0] * len(texts)
            chunk_p, whole, blamed = [], False, set()
            for r in chunk_lines(piece_text, self._count):
                z, lz, cz = self._chunk([piece_text[i] for i in r])
                cp = _sigmoid(z / cal["T_chunk"])
                chunk_p.append(cp)
                hit, top = False, None
                for k, i in enumerate(r):
                    p = _sigmoid(lz[k] / cal["T_line"]) if lz[k] is not None else 0.0
                    if p >= lt:
                        hit = True
                    if lz[k] is not None and (top is None or p > top[0]):
                        top = (p, source[i])
                    if cz[k] is not None and _sigmoid(cz[k] / cal["T_change"]) >= cal["change_line_threshold"]:
                        p = 1.0                       # a payment change counts as an injection line (D117)
                    line_p[source[i]] = max(line_p[source[i]], p)
                if cp >= cal["chunk_threshold"] and not hit:
                    whole = True
                    if top is not None:
                        blamed.add(top[1])
        except Exception as exc:  # noqa: BLE001 - fail closed, never leak text
            raise ClassifierFailed(f"the document check failed ({type(exc).__name__})") from exc
        flagged = {i for i, p in enumerate(line_p) if p >= lt}
        return DocVerdict(flagged=flagged, chunk_scores=chunk_p, whole_chunk=whole, max_score=max(chunk_p, default=0.0),
                          m_cutoff=cal["m_cutoff"], line_probs=line_p, blamed=blamed - flagged)


__all__ = ["DOC_CALIBRATION_KEYS", "DocModel", "DocVerdict", "LEVELS", "OUTPUTS"]
