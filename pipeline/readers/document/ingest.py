"""A file on disk -> text the Q-LLM may read. OCR, then the injection check, then the reader text.

    path ──► ocr.adapter.ocr_file ──► OCR message ──► injection.scan ──► scan message
                (extract.py)          {tag, content, line}                {lines}
                                                                              │
                          reader text, in order ◄────────────────────────────┘
                          + taint reasons, suspect addresses

- The reader gets every line in order (ScanMessage.reader_text, D31): verified
  lines and image OCR text as read, withheld lines as their placeholder
  (`injection detected`, `white text`, `ocr not detected`). Withheld text never
  reaches a model; only line numbers reach the reasons.
- The document is tainted when any line was not verified, when the file had no
  visual check (txt, md, csv), or when the extractor removed invisible characters.
- OCR failure, a failed check, or neither verified text nor image OCR text:
  E_DOCUMENT_BLOCKED.
"""
from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from ...core.errors import PipelineError
from ...core.doc_contract import LineOrigin, OcrTag
from ...injection.detect import Classifier, ScanFailed, ScanResult, scan
from ...ocr.adapter import OcrFailed, OcrResult, ocr_file


@dataclass(frozen=True)
class FileReading:
    name: str
    text: str                          # ScanMessage.reader_text(); never logged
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
    text = result.message.reader_text()
    has_image_ocr = any(ln.tag is OcrTag.UNVERIFIED and ln.origin is LineOrigin.IMAGE
                        and ln.content.strip() for ln in ocr.message.lines)
    if not result.message.verified_text().strip() and not has_image_ocr:
        raise PipelineError("E_DOCUMENT_BLOCKED", name=name, detail="no line of it could be verified")
    reasons = list(result.reasons)
    if not ocr.visually_checked:
        reasons.append("some lines had no independent text verification")
    if ocr.hidden_chars_removed:
        reasons.append(f"{ocr.hidden_chars_removed} invisible characters were removed")
    return FileReading(name=name, text=text, ocr=ocr, result=result, taint_reasons=tuple(reasons))


__all__ = ["FileReading", "read_file"]
