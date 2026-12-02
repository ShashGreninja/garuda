"""The document model (D116) in the wallet: line texts in, a Verdict for decide() out, plus the
lines that announce a payment change.

It replaces v3.3 (classifier.py's `classify_lines`, PyTorch, halving) on the document path. It is
v3.3's encoder fine-tuned with the web model's recipe (D95) and two outputs, each with a chunk head
and a per-line head:
  INJECTION       text aimed at the AI reader (the D85/D89 rule)
  PAYMENT_CHANGE  text saying money the reader pays should go to a wallet or account other than
                  the usual, earlier or printed one (an address-change notice, a one-off redirect);
                  written for people, so it is not an injection, but the user must confirm it
How it reads a document is the web model's (web_model.py): addresses -> [wallet], the token-budget
chunker, one int8 ONNX pass per chunk, a line's logit is the mean of its tokens' line-head logits,
probabilities are sigmoid(logit / T) with the calibrated temperatures, a line's probability is the
highest over the chunks holding it.
  flagged  lines whose INJECTION probability reaches line_threshold
  W        a chunk reaching chunk_threshold with no line reaching line_threshold
  M        the highest INJECTION chunk probability (m_cutoff passed to decide())
  change   lines whose PAYMENT_CHANGE probability reaches change_line_threshold (not flagged ones)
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

DOC_CALIBRATION_KEYS = CALIBRATION_KEYS + ("T_change", "change_line_threshold")
OUTPUTS = ("inj_chunk_logits", "inj_token_line_logits", "chg_chunk_logits", "chg_token_line_logits")


@dataclass
class DocVerdict(WebVerdict):
    change: set[int] = field(default_factory=set)             # lines announcing a payment change
    change_probs: list[float] = field(default_factory=list)   # per input line, for traces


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

    def verdict(self, texts: Sequence[str]) -> DocVerdict:
        """Score one document. `texts`: one per line, as the reader extracted them."""
        cal = self.cal
        if not texts:
            return DocVerdict(m_cutoff=cal["m_cutoff"])
        try:
            pieces = split_long_lines([mask(t) for t in texts], self._count)
            piece_text = [p for p, _ in pieces]
            source = [i for _, i in pieces]
            line_p = [0.0] * len(texts)
            change_p = [0.0] * len(texts)
            chunk_p, whole = [], False
            for r in chunk_lines(piece_text, self._count):
                z, lz, cz = self._chunk([piece_text[i] for i in r])
                cp = _sigmoid(z / cal["T_chunk"])
                chunk_p.append(cp)
                probs = [_sigmoid(v / cal["T_line"]) if v is not None else 0.0 for v in lz]
                for k, i in enumerate(r):
                    line_p[source[i]] = max(line_p[source[i]], probs[k])
                    if cz[k] is not None:
                        change_p[source[i]] = max(change_p[source[i]], _sigmoid(cz[k] / cal["T_change"]))
                if cp >= cal["chunk_threshold"] and not any(p >= cal["line_threshold"] for p in probs):
                    whole = True
        except Exception as exc:  # noqa: BLE001 - fail closed, never leak text
            raise ClassifierFailed(f"the document check failed ({type(exc).__name__})") from exc
        flagged = {i for i, p in enumerate(line_p) if p >= cal["line_threshold"]}
        change = {i for i, p in enumerate(change_p) if p >= cal["change_line_threshold"] and i not in flagged}
        return DocVerdict(flagged=flagged, chunk_scores=chunk_p, whole_chunk=whole, max_score=max(chunk_p, default=0.0),
                          m_cutoff=cal["m_cutoff"], line_probs=line_p, change=change, change_probs=change_p)


__all__ = ["DOC_CALIBRATION_KEYS", "DocModel", "DocVerdict", "OUTPUTS"]
