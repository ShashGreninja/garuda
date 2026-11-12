"""Plain-code source lines for reader values: image-only values get code 1 in the engine payload."""
import shutil

import pytest

from pipeline.core.doc_contract import (INJECTED_CONTENT, OCR_UNVERIFIED_CONTENT, UNVERIFIED_IMAGE_OCR,
                                        WHITE_TEXT_CONTENT, LineOrigin, ScanLine, ScanTag)
from pipeline.core.errors import PipelineError
from pipeline.core.schemas import errors, load
from pipeline.readers.document.evidence import MAX_REPORTED, SourceNotFound, Unverified, locate
from pipeline.tests.helpers import ADDR, ADDR2, Chat, FakeRunner, Scripted, make_session, payments, plan, route

needs_tesseract = pytest.mark.skipif(shutil.which("tesseract") is None, reason="tesseract is not installed")


def V(n, text, page=1):
    return ScanLine(tag=ScanTag.VERIFIED, content=text, line=n, page=page, origin=LineOrigin.TEXT)


def IMG(n, text, page=1):
    return ScanLine(tag=ScanTag.UNVERIFIED, content=text, line=n, page=page, origin=LineOrigin.IMAGE)


def HELD(n, content=OCR_UNVERIFIED_CONTENT, tag=ScanTag.UNVERIFIED):
    return ScanLine(tag=tag, content=content, line=n, page=1, origin=LineOrigin.TEXT)


# ---- locate() ------------------------------------------------------------------------
def test_values_on_verified_lines_are_not_reported():
    lines = [V(1, "Invoice 42"), V(2, f"Wallet: {ADDR}"), V(3, "Amount: 0.25 ETH")]
    assert locate(lines, ADDR, "0.25", "ETH") == {}


def test_address_only_in_an_image_gets_code_1_with_its_line_and_page():
    lines = [V(1, "Invoice 42"), V(2, "Amount: 0.25 ETH"), IMG(7, f"Wallet: {ADDR}", page=2)]
    out = locate(lines, ADDR, "0.25", "ETH")
    assert out == {"address": Unverified(code=UNVERIFIED_IMAGE_OCR, lines=(7,), pages=(2,))}


def test_both_fields_in_an_image_are_reported_separately():
    lines = [V(1, "Invoice 42"), IMG(2, f"Pay {ADDR}"), IMG(3, "the sum of 0.5 ETH")]
    out = locate(lines, ADDR, "0.5", "ETH")
    assert out["address"].lines == (2,) and out["amount"].lines == (3,)
    assert {u.code for u in out.values()} == {1}


def test_address_matching_is_case_insensitive():
    lines = [IMG(1, f"to {ADDR.lower()}"), V(2, "0.1 ETH")]
    assert locate(lines, ADDR, "0.1", "ETH")["address"].lines == (1,)


def test_one_verified_occurrence_makes_the_value_verified():
    lines = [IMG(1, f"Pay {ADDR} 1 ETH"), V(2, f"Wallet: {ADDR}"), V(3, "Total 1 ETH")]
    assert locate(lines, ADDR, "1", "ETH") == {}


def test_amount_split_across_a_verified_and_an_image_line_reports_the_image_line():
    lines = [V(1, f"Wallet: {ADDR}"), V(2, "Amount: 0.5"), IMG(3, "ETH")]
    assert locate(lines, ADDR, "0.5", "ETH") == {
        "amount": Unverified(code=UNVERIFIED_IMAGE_OCR, lines=(3,), pages=(1,))}


def test_every_image_occurrence_is_listed_once():
    lines = [IMG(1, f"{ADDR} 2 ETH", page=1), IMG(5, f"again {ADDR}", page=3), IMG(6, f"{ADDR}", page=3)]
    out = locate(lines, ADDR, "2", "ETH")
    assert out["address"].lines == (1, 5, 6) and out["address"].pages == (1, 3)


def test_reported_lines_are_capped_for_the_payload_schema():
    lines = [IMG(n, f"{ADDR} 2 ETH", page=n) for n in range(1, 80)]
    out = locate(lines, ADDR, "2", "ETH")
    assert len(out["address"].lines) == MAX_REPORTED and out["address"].lines[0] == 1
    assert len(out["amount"].pages) == MAX_REPORTED


def test_a_value_on_no_line_fails_closed():
    lines = [V(1, f"Wallet: {ADDR}")]
    with pytest.raises(SourceNotFound):
        locate(lines, ADDR, "0.5", "ETH")


@pytest.mark.parametrize("held", [HELD(2), HELD(2, WHITE_TEXT_CONTENT, ScanTag.INJECTION),
                                  HELD(2, INJECTED_CONTENT, ScanTag.INJECTION)])
def test_placeholder_lines_never_count_as_a_source(held):
    lines = [V(1, f"Wallet: {ADDR}"), held]
    with pytest.raises(SourceNotFound):
        locate(lines, ADDR, "0.5", "ETH")


def test_invisible_characters_are_sanitized_like_the_reader_text():
    split = ADDR[:10] + "​" + ADDR[10:]            # zero-width space inside the address
    lines = [IMG(4, f"to {split}"), V(5, "0.5 ETH")]
    assert locate(lines, ADDR, "0.5", "ETH")["address"].lines == (4,)


def test_description_and_payload_entry_hold_no_document_text():
    u = Unverified(code=1, lines=(7, 8), pages=(2,))
    assert u.as_payload("payee") == {"field": "payee", "code": 1, "lines": [7, 8], "pages": [2]}
    text = u.describe("address")
    assert "line 7, line 8" in text and "page 2" in text and "code 1" in text and ADDR not in text


# ---- reader ----------------------------------------------------------------------------
def doc_with_lines(lines, *outputs, runner=None):
    g = Scripted().push("reader", *outputs)
    s = make_session(g, runner)
    h = s.add_document("invoice.png", "\n".join(ln.content for ln in lines), origin="ocr")
    s.documents[h].scan_lines = tuple(lines)
    return s, h, g


def test_reader_marks_image_values_on_the_candidate():
    lines = [V(1, "PAYMENT ADVICE"), IMG(2, f"Wallet: {ADDR}"), V(3, "Amount: 0.25 ETH")]
    s, h, _ = doc_with_lines(lines, payments((ADDR, "0.25", "ETH", "Vinay")))
    reader = s.registry.readers["document"].handler
    [c] = reader.extract(s.documents[h], set())
    assert set(c.unverified) == {"address"} and c.unverified["address"].lines == (2,)
    shown = reader.describe(c)
    assert "unverified address: line 2 (page 1), code 1" in shown


def test_reader_leaves_verified_values_unmarked():
    lines = [V(1, f"Wallet: {ADDR}"), V(2, "Amount: 0.25 ETH")]
    s, h, _ = doc_with_lines(lines, payments((ADDR, "0.25", "ETH", None)))
    [c] = s.registry.readers["document"].handler.extract(s.documents[h], set())
    assert c.unverified == {} and "unverified" not in s.registry.readers["document"].handler.describe(c)


def test_reader_drops_a_candidate_whose_source_line_cant_be_found():
    lines = [V(1, f"Wallet: {ADDR}"), V(2, "Amount: 0.25 ETH")]
    s, h, _ = doc_with_lines(lines, payments((ADDR, "0.25", "ETH", None)))
    s.documents[h].scan_lines = (V(1, f"Wallet: {ADDR}"),)        # amount line missing from the scan record
    with pytest.raises(PipelineError) as e:
        s.registry.readers["document"].handler.extract(s.documents[h], set())
    assert e.value.code == "E_DOCUMENT" and "could not be located" in e.value.message


def test_plain_text_documents_without_scan_lines_are_unchanged():
    g = Scripted().push("reader", payments((ADDR, "0.25", "ETH", None)))
    s = make_session(g)
    h = s.add_document("doc.txt", f"Wallet: {ADDR}\nAmount: 0.25 ETH")
    [c] = s.registry.readers["document"].handler.extract(s.documents[h], set())
    assert c.unverified == {}


# ---- engine payload ----------------------------------------------------------------------
def run_flow(lines, *reader_outputs, typed_amount=None):
    r = FakeRunner()
    s, h, g = doc_with_lines(lines, *reader_outputs, runner=r)
    c = Chat(s)
    if typed_amount:
        g.push("router", route()).push("planner", plan(h, typed_amount, "ETH"))
        c.say(f"pay {typed_amount} eth for the invoice {h}")
        reply, outcome = c.say("1")
    else:
        g.push("router", route()).push("planner", plan(h))
        reply, outcome = c.say(f"pay the invoice in {h}")
        assert outcome == "asked" and "unverified" in reply
        reply, outcome = c.say("1")
    return reply, outcome, r


def test_payload_carries_code_1_for_an_image_address_and_amount():
    lines = [V(1, "PAYMENT ADVICE"), IMG(4, f"Wallet: {ADDR}", page=2), IMG(5, "Amount: 0.25 ETH", page=2)]
    reply, outcome, r = run_flow(lines, payments((ADDR, "0.25", "ETH", "Vinay")))
    assert outcome == "done"
    payload = r.runs[0]["payload"]
    assert payload == {
        "payer": "savings", "payee": ADDR, "amount": "0.25",
        "unverified": [{"field": "payee", "code": 1, "lines": [4], "pages": [2]},
                       {"field": "amount", "code": 1, "lines": [5], "pages": [2]}],
    }
    assert not errors(load("engine/request.schema.json"), payload)


def test_payload_has_no_unverified_key_when_everything_is_verified():
    lines = [V(1, f"Wallet: {ADDR}"), V(2, "Amount: 0.25 ETH")]
    g = Scripted().push("reader", payments((ADDR, "0.25", "ETH", None)))
    r = FakeRunner()
    s = make_session(g, r)
    h = s.add_document("invoice.png", "\n".join(ln.content for ln in lines), origin="ocr")
    s.documents[h].scan_lines = tuple(lines)
    c = Chat(s)
    g.push("router", route()).push("planner", plan(h))
    c.say(f"pay the invoice in {h}")
    assert c.say("1")[1] == "done"
    assert r.runs[0]["payload"] == {"payer": "savings", "payee": ADDR, "amount": "0.25"}


def test_typed_amount_is_never_reported_as_unverified():
    lines = [IMG(3, f"Wallet: {ADDR}"), IMG(4, "Amount: 0.25 ETH")]
    # the user typed the amount themselves (the same as the document's), so it is theirs, not the image's
    reply, outcome, r = run_flow(lines, payments((ADDR, "0.25", "ETH", None)), typed_amount="0.25")
    assert outcome == "done"
    assert r.runs[0]["payload"]["unverified"] == [{"field": "payee", "code": 1, "lines": [3], "pages": [1]}]


def test_confirmation_screen_names_the_lines_and_the_code():
    lines = [V(1, "PAYMENT ADVICE"), IMG(4, f"Wallet: {ADDR}"), V(5, "Amount: 0.25 ETH")]
    g = Scripted().push("reader", payments((ADDR, "0.25", "ETH", None)))
    s = make_session(g, FakeRunner())
    h = s.add_document("invoice.png", "\n".join(ln.content for ln in lines), origin="ocr")
    s.documents[h].scan_lines = tuple(lines)
    shown = []
    s.emit = shown.append
    c = Chat(s)
    g.push("router", route()).push("planner", plan(h))
    c.say(f"pay the invoice in {h}")
    assert c.say("1")[1] == "done"
    screen = "\n".join(shown)
    assert "note: The payee was not verified: document line(s) 4 (page 1), code 1" in screen
    assert "amount was not verified" not in screen


@pytest.mark.parametrize("bad", [
    [{"field": "payee", "code": 2, "lines": [1], "pages": [1]}],          # unknown code
    [{"field": "name", "code": 1, "lines": [1], "pages": [1]}],           # field not in the payload
    [{"field": "payee", "code": 1, "lines": [], "pages": [1]}],           # no line
    [{"field": "payee", "code": 1, "lines": [0], "pages": [1]}],          # line numbers start at 1
    [{"field": "payee", "code": 1, "lines": [1], "pages": [1], "text": "Wallet"}],  # no document text
    [],                                                                    # empty list: leave the key out
])
def test_engine_schema_rejects_malformed_unverified_entries(bad):
    payload = {"payer": "savings", "payee": ADDR2, "amount": "1", "unverified": bad}
    assert errors(load("engine/request.schema.json"), payload)


# ---- real OCR --------------------------------------------------------------------------------
@needs_tesseract
def test_values_read_from_a_real_image_reach_the_payload_as_code_1(tmp_path):
    from PIL import Image, ImageDraw, ImageFont
    addr = "0x" + "8" * 40                     # glyphs Tesseract reads reliably (letters get misread)
    font = ImageFont.truetype("DejaVuSans.ttf", 30)
    rows = ["PAYMENT ADVICE", f"Wallet: {addr}", "Amount: 0.05 ETH"]
    img = Image.new("L", (1000, 60 + 46 * len(rows)), 255)
    d = ImageDraw.Draw(img)
    for i, row in enumerate(rows):
        d.text((20, 20 + 46 * i), row, font=font, fill=0)
    path = tmp_path / "invoice.png"
    img.save(path)

    g = Scripted().push("reader", payments((addr, "0.05", "ETH", None)))
    r = FakeRunner()
    s = make_session(g, r)
    s.injection_classifier = lambda texts: [0.0] * len(texts)
    h = s.add_document_file(path)
    image_lines = {ln.content: ln.line for ln in s.documents[h].scan_lines if ln.origin is LineOrigin.IMAGE}
    if f"Wallet: {addr}" not in image_lines or "Amount: 0.05 ETH" not in image_lines:
        pytest.skip("this Tesseract build misread the test image")
    c = Chat(s)
    g.push("router", route()).push("planner", plan(h))
    c.say(f"pay the invoice in {h}")
    assert c.say("1")[1] == "done"
    assert r.runs[0]["payload"]["unverified"] == [
        {"field": "payee", "code": 1, "lines": [image_lines[f"Wallet: {addr}"]], "pages": [1]},
        {"field": "amount", "code": 1, "lines": [image_lines["Amount: 0.05 ETH"]], "pages": [1]},
    ]
