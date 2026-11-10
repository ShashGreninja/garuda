"""OCR output -> Document. The one place a document enters the interpreter's state.

    doc = document_from_ocr(extract("invoice.pdf"))   # extract() is the OCR branch's
    state.documents["pdf"] = doc

The injection check runs here, once per document, before any model reads it.
A flagged document is still loaded, with `tainted=True`. Every value the Q-LLM
reads from it then carries the taint, which forces the approval screen, and the
reasons (page names only) and any rule-hit addresses travel with it so the
approval screen can say which value looks manipulated.
"""
from __future__ import annotations

import os
from pathlib import Path

from ..injection.detect import Classifier, scan_document
from ..qllm.extract import MAX_CHUNK_CHARS
from .ocr_repair import repair_addresses
from .orchestrator import Document, PlanRejected


def _split(text: str, limit: int = MAX_CHUNK_CHARS) -> list[str]:
    """Cut a long page into chunks the Q-LLM accepts, preferring blank-line breaks."""
    chunks: list[str] = []
    while len(text) > limit:
        cut = text.rfind("\n\n", 0, limit)
        cut = cut if cut > 0 else limit
        chunks.append(text[:cut].strip())
        text = text[cut:]
    if text.strip():
        chunks.append(text.strip())
    return [c for c in chunks if c]


def document_from_ocr(ocr_result: dict, classifier: Classifier | None = None) -> Document:
    if not isinstance(ocr_result, dict) or not ocr_result.get("ok"):
        raise PlanRejected("the document could not be read")
    # Optional: undo OCR letter/digit confusion in wallet addresses (checksum-refereed)
    # before anything reads the text. Off by default: on real Tesseract output it raised
    # exactly-read addresses from 37% to 50%, but legitimate payments still failed
    # (Tesseract also truncates long hex strings) while more attacker addresses became
    # extractable (all flagged). Turn on once the OCR stage stops truncating addresses.
    if os.environ.get("OCR_ADDRESS_REPAIR", "0") == "1":
        ocr_result = {**ocr_result, "sections": [{**s, "text": repair_addresses(s.get("text") or "")}
                                                 for s in ocr_result.get("sections") or []]}
    chunks = [c for s in ocr_result.get("sections") or [] for c in _split(s.get("text") or "")]
    if not chunks:
        raise PlanRejected("the document has no readable text")
    name = Path(str(ocr_result.get("file") or "document")).name
    scan = scan_document(ocr_result, classifier=classifier)
    return Document(name=name, chunks=chunks, tainted=scan.flagged, taint_reasons=scan.reasons,
                    suspect_addresses=scan.override_addresses)
