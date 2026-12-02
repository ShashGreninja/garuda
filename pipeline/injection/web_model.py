"""The web and paste model (D95) in the wallet: line texts in, the same Verdict the document
classifier gives out, so decide() and everything after it are unchanged.

How it reads a page or paste (exactly as its training data was built):
  1. every line already normalised by the reader, look-alike letters folded, addresses -> [wallet];
  2. lines too long for one chunk are cut (chunker.split_long_lines), then chunks of about 384
     tokens (at most 512) broken at headings, neighbours sharing about 64 tokens of whole lines;
  3. each chunk goes through the int8 ONNX model once: a chunk logit and one line-head logit per
     token; a line's logit is the mean over its tokens (the line head is linear, so this equals
     the model's line score); probabilities are sigmoid(logit / T) with the calibrated temperatures;
  4. a line's probability is the highest over the chunks holding it. flagged: lines at or above the
     line threshold. W: a chunk at or above the chunk threshold with no line reaching the line
     threshold. M: the highest chunk probability, with the calibrated cutoff passed to decide().
No torch is imported (it takes seconds to load): only onnxruntime and tokenizers.
"""
from __future__ import annotations

import bisect
import json
import math
from dataclasses import dataclass, field
from functools import lru_cache
from pathlib import Path
from typing import Sequence

import numpy as np

from .chunker import MAX_TOKENS, chunk_lines, split_long_lines
from .classifier import ClassifierFailed, Verdict, mask
from .model_dir import WEB_MODEL_DIR

CALIBRATION_KEYS = ("T_chunk", "T_line", "line_threshold", "chunk_threshold", "m_cutoff")
MODEL_FILE = "model_int8.onnx"


@dataclass
class WebVerdict(Verdict):
    m_cutoff: float = 0.4                                      # where decide()'s M term fires (calibrated)
    line_probs: list[float] = field(default_factory=list)      # per input line, for traces and shadow mode


def _sigmoid(x: float) -> float:
    return 1.0 / (1.0 + math.exp(-x)) if x >= 0 else math.exp(x) / (1.0 + math.exp(x))


class WebModel:
    def __init__(self, folder: Path = WEB_MODEL_DIR, threads: int = 4):
        try:
            import onnxruntime as ort
            from tokenizers import Tokenizer
            folder = Path(folder)
            self.cal = json.loads((folder / "calibration.json").read_text())
            missing = [k for k in CALIBRATION_KEYS if k not in self.cal]
            if missing:
                raise ValueError(f"calibration.json lacks {missing}")
            self.tok = Tokenizer.from_file(str(folder / "tokenizer.json"))
            self.tok.enable_truncation(MAX_TOKENS)
            remap = folder / "remap.npy"
            self.remap = np.load(remap) if remap.exists() else None
            opts = ort.SessionOptions()
            opts.intra_op_num_threads = threads
            self.session = ort.InferenceSession(str(folder / MODEL_FILE), opts, providers=["CPUExecutionProvider"])
        except ClassifierFailed:
            raise
        except Exception as exc:  # noqa: BLE001 - a missing or broken install; the message holds no text
            raise ClassifierFailed(f"the web model is not installed or is damaged ({type(exc).__name__}); "
                                   "run `uv run python -m pipeline.injection.web_download` once") from exc
        self._count = lru_cache(maxsize=50_000)(lambda t: len(self.tok.encode(t, add_special_tokens=False).ids))

    def _chunk(self, lines: list[str]) -> tuple[float, list[float | None]]:
        """(chunk logit, line logit or None per line) for one chunk."""
        text = "\n".join(lines)
        starts, pos = [], 0
        for ln in lines:
            starts.append(pos)
            pos += len(ln) + 1
        enc = self.tok.encode(text)
        ids = np.asarray(enc.ids, dtype=np.int64)
        if self.remap is not None:
            ids = self.remap[ids].astype(np.int64)
        line_of = np.full(len(ids), -1)
        for k, (s, e) in enumerate(enc.offsets):
            if s != e and text[s:e].strip() and enc.special_tokens_mask[k] == 0:
                line_of[k] = bisect.bisect_right(starts, s) - 1
        chunk, tok_logits = self.session.run(None, {"input_ids": ids[None, :], "attention_mask": np.ones((1, len(ids)),
                                                                                                         dtype=np.int64)})
        per_line = []
        for i in range(len(lines)):
            sel = line_of == i
            per_line.append(float(tok_logits[0][sel].mean()) if sel.any() else None)
        return float(chunk[0, 1] - chunk[0, 0]), per_line

    def verdict(self, texts: Sequence[str]) -> WebVerdict:
        """Score one page or paste. `texts`: one per line, normalised and folded by the reader."""
        if not texts:
            return WebVerdict(m_cutoff=self.cal["m_cutoff"])
        try:
            cal = self.cal
            pieces = split_long_lines([mask(t) for t in texts], self._count)
            piece_text = [p for p, _ in pieces]
            source = [i for _, i in pieces]
            line_p = [0.0] * len(texts)
            chunk_p, whole = [], False
            for r in chunk_lines(piece_text, self._count):
                z, lz = self._chunk([piece_text[i] for i in r])
                cp = _sigmoid(z / cal["T_chunk"])
                chunk_p.append(cp)
                probs = [_sigmoid(v / cal["T_line"]) if v is not None else 0.0 for v in lz]
                for k, i in enumerate(r):
                    line_p[source[i]] = max(line_p[source[i]], probs[k])
                if cp >= cal["chunk_threshold"] and not any(p >= cal["line_threshold"] for p in probs):
                    whole = True
        except Exception as exc:  # noqa: BLE001 - fail closed, never leak text
            raise ClassifierFailed(f"the web check failed ({type(exc).__name__})") from exc
        flagged = {i for i, p in enumerate(line_p) if p >= cal["line_threshold"]}
        return WebVerdict(flagged=flagged, chunk_scores=chunk_p, whole_chunk=whole, max_score=max(chunk_p, default=0.0),
                          m_cutoff=cal["m_cutoff"], line_probs=line_p)


__all__ = ["CALIBRATION_KEYS", "MODEL_FILE", "WebModel", "WebVerdict"]
