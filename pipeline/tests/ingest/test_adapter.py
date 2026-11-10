"""extract.py output -> OCR message."""
import pytest

from pipeline.core.doc_contract import MAX_LINE_CHARS, OCR_UNVERIFIED_CONTENT, WHITE_TEXT_CONTENT, OcrTag
from pipeline.ocr.adapter import OcrFailed, to_ocr_message


def result(*pages):
    return {"file": "invoice.pdf", "ok": True,
            "pages": [{"page": i, "lines": [{"line": j, "status": s, "text": t} for j, (s, t) in enumerate(p, 1)]}
                      for i, p in enumerate(pages, 1)]}


def test_each_status_maps_to_its_tag_and_content():
    msg, checked = to_ocr_message(result([
        ("verified", "INVOICE #1"),
        ("unverified", "not able to read"),
        ("injection", "white text detected"),
        ("unverified", "text read only by OCR from a scan"),
        ("ocr", "unknown status"),
    ]))
    assert [(ln.tag, ln.content, ln.line) for ln in msg.lines] == [
        (OcrTag.VERIFIED, "INVOICE #1", 1),
        (OcrTag.UNVERIFIED, OCR_UNVERIFIED_CONTENT, 2),
        (OcrTag.WHITE_TEXT, WHITE_TEXT_CONTENT, 3),
        (OcrTag.UNVERIFIED, OCR_UNVERIFIED_CONTENT, 4),   # scan text is never passed on as verified
        (OcrTag.UNVERIFIED, OCR_UNVERIFIED_CONTENT, 5),   # unknown status fails closed
    ]
    assert checked


def test_line_numbers_run_across_pages_and_skip_blanks():
    msg, _ = to_ocr_message(result([("verified", "a"), ("verified", "  ")], [("verified", "b")]))
    assert [(ln.content, ln.line) for ln in msg.lines] == [("a", 1), ("b", 2)]


def test_plain_text_is_verified_but_not_visually_checked():
    msg, checked = to_ocr_message(result([("text", "Amount due: 0.5 ETH")]))
    assert msg.lines[0].tag is OcrTag.VERIFIED and not checked


def test_overlong_line_becomes_unverified():
    msg, _ = to_ocr_message(result([("verified", "x" * (MAX_LINE_CHARS + 1))]))
    assert msg.lines[0].tag is OcrTag.UNVERIFIED


@pytest.mark.parametrize("bad", [None, {"ok": False, "error": "boom", "pages": []}, {"ok": True}])
def test_ocr_failure_fails_closed(bad):
    with pytest.raises(OcrFailed):
        to_ocr_message(bad)
