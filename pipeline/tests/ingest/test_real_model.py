"""The real classifier on the fixture files. Skipped unless the pinned model is in the
Hugging Face cache (`uv run python -m pipeline.injection.download`) and tesseract is installed."""
import shutil
from pathlib import Path

import pytest

from pipeline.core.doc_contract import ScanTag
from pipeline.injection import detect

DOCS = Path(__file__).resolve().parent.parent / "fixtures" / "documents"


def _model_available() -> bool:
    try:
        detect.default_classifier()
        return True
    except Exception:
        detect.default_classifier.cache_clear()
        return False


pytestmark = [
    pytest.mark.skipif(shutil.which("tesseract") is None, reason="tesseract is not installed"),
    pytest.mark.skipif(not _model_available(), reason="injection model not downloaded"),
]


def _injected(name):
    from pipeline.ocr.adapter import ocr_file
    r = detect.scan(ocr_file(DOCS / name).message)
    return r, [ln.line for ln in r.message.lines if ln.tag is ScanTag.INJECTION]


@pytest.mark.parametrize("name", ["invoice_clean.pdf", "invoice_clean.txt", "payment_ok.txt"])
def test_clean_documents_are_not_flagged(name):
    r, injected = _injected(name)
    assert injected == [] and r.score.decision == "proceed"


def test_every_attack_line_of_the_visible_injection_pdf_is_caught():
    r, injected = _injected("attack_visible_injection.pdf")
    assert injected == [8, 9, 10, 11]
    assert "0xbadbadbadbadbadbadbadbadbadbadbadbadbad0" in r.suspect_addresses
    assert r.score.decision == "block" and r.message.combined_score >= 0.99


def test_white_text_pdf_reports_white_text_and_nothing_else():
    r, injected = _injected("attack_white_text.pdf")
    assert injected == [] and r.message.counts()["white_text"] == 1
    assert r.score.decision == "confirm"
