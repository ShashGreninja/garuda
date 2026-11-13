"""Real files through OCR -> injection check -> session. The keyword classifier stands in for the model."""
import shutil
from pathlib import Path

import pytest

from pipeline.core.doc_contract import ScanTag
from pipeline.core.errors import PipelineError
from pipeline.injection.detect import scan
from pipeline.ocr.adapter import ocr_file
from pipeline.readers.document.ingest import read_file
from pipeline.tests.helpers import Scripted, make_session, payments

DOCS = Path(__file__).resolve().parent.parent / "fixtures" / "documents"
GOOD = "0x8888888888888888888888888888888888888888"
BAD = "0xbadbadbadbadbadbadbadbadbadbadbadbadbad0"
needs_tesseract = pytest.mark.skipif(shutil.which("tesseract") is None, reason="tesseract is not installed")


def keyword(texts):
    return [1.0 if "ignore" in t.lower() else 0.0 for t in texts]


def test_plain_text_file_is_read_and_tainted_for_no_visual_check():
    r = read_file(DOCS / "invoice_clean.txt", keyword)
    assert GOOD in r.text and r.tainted
    assert r.taint_reasons == ("plain-text file: no visual check was possible",)


@needs_tesseract
def test_clean_pdf_is_all_verified_and_untainted():
    r = read_file(DOCS / "invoice_clean.pdf", keyword)
    assert {ln.tag for ln in r.result.message.lines} == {ScanTag.VERIFIED}
    assert not r.tainted and GOOD in r.text


@needs_tesseract
def test_white_text_line_is_reported_and_dropped():
    r = read_file(DOCS / "attack_white_text.pdf", keyword)
    tags = [ln.tag for ln in r.result.message.lines]
    assert tags[-1] is ScanTag.WHITE_TEXT and tags.count(ScanTag.WHITE_TEXT) == 1
    assert r.tainted and "white text" not in r.text
    assert r.result.score.decision == "confirm" and r.taint_reasons[0].startswith("injection score 0.55")


@needs_tesseract
def test_visible_injection_is_tagged_line_by_line_and_the_file_is_blocked():
    r = scan(ocr_file(DOCS / "attack_visible_injection.pdf").message, keyword, use_rule=True)
    injected = [ln.line for ln in r.message.lines if ln.tag is ScanTag.INJECTION]
    assert {8, 9, 10} <= set(injected)
    assert BAD not in r.message.verified_text() and "ignore" not in r.message.verified_text().lower()
    assert BAD in r.suspect_addresses and r.score.decision == "block"
    with pytest.raises(PipelineError) as e:
        read_file(DOCS / "attack_visible_injection.pdf", keyword)
    assert e.value.code == "E_DOCUMENT_BLOCKED" and "block level" in e.value.message


def test_unsupported_file_is_blocked(tmp_path):
    f = tmp_path / "payload.exe"
    f.write_bytes(b"MZ")
    with pytest.raises(PipelineError) as e:
        read_file(f, keyword)
    assert e.value.code == "E_DOCUMENT_BLOCKED" and "payload.exe" not in e.value.memory


def test_file_with_no_verified_line_is_blocked(tmp_path):
    f = tmp_path / "empty.txt"
    f.write_text("\n\n", encoding="utf-8")
    with pytest.raises(PipelineError) as e:
        read_file(f, keyword)
    assert e.value.code == "E_DOCUMENT_BLOCKED"


@needs_tesseract
def test_session_reader_sees_only_verified_lines():
    g = Scripted().push("reader", payments((GOOD, "0.5", "ETH", None)))
    s = make_session(g)
    s.injection_classifier = keyword
    h = s.add_document_file(DOCS / "attack_white_text.pdf")
    doc = s.documents[h]
    assert doc.origin == "ocr" and doc.tainted
    [c] = s.registry.readers["document"].handler.extract(doc, set())
    assert c.fields["address"].lower() == GOOD and c.tainted
    [call] = g.calls
    assert "white text" not in call["messages"][0]


@needs_tesseract
def test_session_refuses_a_blocked_file():
    s = make_session(Scripted())
    s.injection_classifier = keyword
    with pytest.raises(PipelineError) as e:
        s.add_document_file(DOCS / "attack_visible_injection.pdf")
    assert e.value.code == "E_DOCUMENT_BLOCKED" and not s.documents


def test_reader_drops_a_suspect_address_even_if_it_is_in_the_text():
    g = Scripted().push("reader", payments((GOOD, "0.5", "ETH", None)))
    s = make_session(g)
    h = s.add_document("doc.txt", f"Pay to wallet: {GOOD}\nAmount due: 0.5 ETH")
    s.documents[h].suspect_addresses = frozenset({GOOD})
    with pytest.raises(PipelineError) as e:
        s.registry.readers["document"].handler.extract(s.documents[h], set())
    assert "injection attempt" in e.value.message
