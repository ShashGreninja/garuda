"""A file on disk -> text the Q-LLM may read. OCR, then the injection check, then verified lines only.

    path ──► ocr.adapter.ocr_file ──► OCR message ──► injection.scan ──► scan message
                (extract.py)          {tag, content, line}                {combined_score, lines}
                                                                              │
                          verified lines only, in order ◄────────────────────┘
                          + taint reasons, suspect addresses

- `injection`, `white_text` and `unverified` lines never reach a model; only
  their line numbers reach the reasons.
- The document is tainted when any line was not verified, when the file had no
  visual check (txt, md, csv), or when the extractor removed invisible characters.
- OCR failure, a failed check, or no verified line at all: E_DOCUMENT_BLOCKED,
  nothing from the file is used (fail closed).
- combined_score (injection/score.py, D22) decides: below CONFIRM_AT the file is used;
  from CONFIRM_AT the document is tainted with the score as a reason; at BLOCK_AT or
  above, E_DOCUMENT_BLOCKED.
"""
from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from ...core.errors import PipelineError
from ...injection.detect import Classifier, ScanFailed, ScanResult, scan
from ...injection.score import BLOCK, BLOCK_AT, CONFIRM
from ...ocr.adapter import OcrFailed, OcrResult, ocr_file


@dataclass(frozen=True)
class FileReading:
    name: str
    text: str                          # verified lines only; never logged
    ocr: OcrResult
    result: ScanResult
    taint_reasons: tuple[str, ...]

    @property
    def tainted(self) -> bool:
        return bool(self.taint_reasons)


def read_file(path: str | Path, classifier: Classifier | None = None) -> FileReading:
    path = Path(path)
    name = path.name
    try:
        ocr = ocr_file(path)
        result = scan(ocr.message, classifier=classifier)
    except (OcrFailed, ScanFailed) as exc:
        raise PipelineError("E_DOCUMENT_BLOCKED", name=name, detail=str(exc)) from exc
    if result.score.decision == BLOCK:
        raise PipelineError("E_DOCUMENT_BLOCKED", name=name,
                            detail=f"{result.score.summary()} is at or above the block level {BLOCK_AT:.2f}")
    text = result.message.verified_text()
    if not text.strip():
        raise PipelineError("E_DOCUMENT_BLOCKED", name=name, detail="no line of it could be verified")
    reasons = list(result.reasons)
    if result.score.decision == CONFIRM:
        reasons.insert(0, f"{result.score.summary()}: check every value from this file")
    if not ocr.visually_checked:
        reasons.append("plain-text file: no visual check was possible")
    if ocr.hidden_chars_removed:
        reasons.append(f"{ocr.hidden_chars_removed} invisible characters were removed")
    return FileReading(name=name, text=text, ocr=ocr, result=result, taint_reasons=tuple(reasons))


__all__ = ["FileReading", "read_file"]
