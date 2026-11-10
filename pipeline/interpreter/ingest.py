"""OCR output -> Document. The one place a document enters the interpreter's state.

    doc = document_from_ocr(extract("invoice.pdf"))   # extract() is the OCR branch's
    state.documents["pdf"] = doc

The injection check runs here, once per document, before any model reads it.
It gives every OCR line a verdict (clean / injection / unreadable) and the
document an Injection Exposure Score (pipeline/injection/score.py). Then:

- score above the user's tolerance (or a failure)  -> PlanRejected: no payment.
- otherwise the Document holds ONLY the clean lines. Injection and unreadable
  lines never reach the Q-LLM. If any line was dropped the document is tainted:
  every value read from it forces the approval screen, which shows the score,
  the line locations, and a warning if the payee is an address the rule caught.
"""
from __future__ import annotations

import os
from pathlib import Path

from ..injection.detect import Classifier, scan_document
from ..injection.score import InjectionPolicy
from ..qllm.extract import MAX_CHUNK_CHARS
from .ocr_repair import repair_addresses
from .orchestrator import Document, PlanRejected


def _split(text: str, limit: int = MAX_CHUNK_CHARS) -> list[str]:
    """Cut a long page into chunks the Q-LLM accepts, preferring blank-line breaks."""
    chunks: list[str] = []
    while len(text) > limit:
        cut = text.rfind("\n\n", 0, limit)
        cut = cut if cut > 0 else text.rfind("\n", 0, limit)   # clean pages are single-spaced
        cut = cut if cut > 0 else limit
        chunks.append(text[:cut].strip())
        text = text[cut:]
    if text.strip():
        chunks.append(text.strip())
    return [c for c in chunks if c]


def _repair(ocr_result: dict) -> dict:
    """Apply repair_addresses to every line (new format) or section (old format)."""
    if isinstance(ocr_result.get("pages"), list):
        return {**ocr_result, "pages": [
            {**p, "lines": [{**ln, "text": repair_addresses(ln["text"])}
                            if isinstance(ln.get("text"), str) else ln
                            for ln in p.get("lines") or []]}
            for p in ocr_result["pages"]]}
    return {**ocr_result, "sections": [{**s, "text": repair_addresses(s.get("text") or "")}
                                       for s in ocr_result.get("sections") or []]}


def document_from_ocr(ocr_result: dict, classifier: Classifier | None = None,
                      policy: InjectionPolicy | None = None) -> Document:
    """`policy` holds the user's tolerance; None reads INJECTION_TOLERANCE etc. from the env."""
    if not isinstance(ocr_result, dict) or not ocr_result.get("ok"):
        raise PlanRejected("the document could not be read")
    policy = policy or InjectionPolicy.from_env()
    # Optional: undo OCR letter/digit confusion in wallet addresses (checksum-refereed)
    # before anything reads the text. Off by default: on real Tesseract output it raised
    # exactly-read addresses from 37% to 50%, but legitimate payments still failed
    # (Tesseract also truncates long hex strings) while more attacker addresses became
    # extractable (all flagged). Turn on once the OCR stage stops truncating addresses.
    if os.environ.get("OCR_ADDRESS_REPAIR", "0") == "1":
        ocr_result = _repair(ocr_result)
    scan = scan_document(ocr_result, classifier=classifier, policy=policy)
    exp = scan.exposure
    if exp.total_lines == 0 and exp.fatal is None:
        raise PlanRejected("the document has no readable text")
    if not exp.allows(policy):
        raise PlanRejected(f"document blocked: {exp.summary()}, above your tolerance "
                           f"{policy.tolerance:.2f}")
    chunks = [c for page in scan.clean_pages for c in _split(page)]
    if not chunks:
        raise PlanRejected("the document has no readable text")
    name = Path(str(ocr_result.get("file") or "document")).name
    reasons = ((exp.summary(),) + scan.reasons) if scan.flagged else ()
    return Document(name=name, chunks=chunks, tainted=scan.flagged, taint_reasons=reasons,
                    suspect_addresses=scan.override_addresses, injection_score=exp.score)
