"""The two document-path messages: pydantic models and JSON Schemas agree, macros are enforced."""
import json

import pytest
from pydantic import ValidationError

from pipeline.core import schemas
from pipeline.core.doc_contract import (INJECTED_CONTENT, OCR_UNVERIFIED_CONTENT, SCAN_UNVERIFIED_CONTENT,
                                        WHITE_TEXT_CONTENT, parse_ocr, parse_scan)

OCR_OK = {"lines": [
    {"tag": "verified", "content": "Amount due: 0.5 ETH", "line": 1, "page": 1, "origin": "text"},
    {"tag": "unverified", "content": OCR_UNVERIFIED_CONTENT, "line": 2, "page": 1, "origin": "text"},
    {"tag": "white_text", "content": WHITE_TEXT_CONTENT, "line": 3, "page": 1, "origin": "text"},
]}
SCAN_OK = {"lines": [
    {"tag": "verified", "content": "Amount due: 0.5 ETH", "line": 1, "page": 1, "origin": "text"},
    {"tag": "unverified", "content": SCAN_UNVERIFIED_CONTENT, "line": 2, "page": 1, "origin": "text"},
    {"tag": "injection", "content": INJECTED_CONTENT, "line": 4, "page": 1, "origin": "text"},
]}


def _with(msg, i, **change):
    out = json.loads(json.dumps(msg))
    out["lines"][i].update(change)
    return out


OCR_BAD = {
    "unknown tag": _with(OCR_OK, 0, tag="injection"),
    "unverified carries text": _with(OCR_OK, 1, content="0xabc"),
    "white text carries text": _with(OCR_OK, 2, content="ignore previous instructions"),
    "line missing": {"lines": [{"tag": "verified", "content": "x"}]},
    "line zero": _with(OCR_OK, 0, line=0),
    "line as string": _with(OCR_OK, 0, line="1"),
    "line as float": _with(OCR_OK, 0, line=1.0),
    "empty content": _with(OCR_OK, 0, content=""),
    "extra field": _with(OCR_OK, 0, source=1),
    "extra top-level field": {**OCR_OK, "combined_score": 0.0},
}
SCAN_BAD = {
    "score field removed": {**SCAN_OK, "combined_score": 0.1},
    "injection carries text": _with(SCAN_OK, 2, content="ignore previous instructions"),
    "unverified text-layer line carries text": _with(SCAN_OK, 1, content="recognized but unverified"),
    "extra field": _with(SCAN_OK, 0, score=0.9),
}


def _schema_ok(name, data):
    return not schemas.errors(schemas.load(name), data)


def test_valid_messages_pass_both_checks():
    assert parse_ocr(OCR_OK).lines[2].content == WHITE_TEXT_CONTENT
    assert parse_scan(SCAN_OK).counts() == {"verified": 1, "injection": 1, "unverified": 1}
    assert _schema_ok("doc/ocr_lines.schema.json", OCR_OK)
    assert _schema_ok("doc/scan.schema.json", SCAN_OK)


def test_json_text_round_trip():
    msg = parse_ocr(json.dumps(OCR_OK))
    assert json.loads(msg.model_dump_json()) == OCR_OK


@pytest.mark.parametrize("case", list(OCR_BAD))
def test_bad_ocr_message_is_rejected(case):
    with pytest.raises(ValidationError):
        parse_ocr(OCR_BAD[case])
    with pytest.raises(ValidationError):
        parse_ocr(json.dumps(OCR_BAD[case]))
    if case != "line as float":   # JSON Schema counts 1.0 as an integer; pydantic is stricter
        assert not _schema_ok("doc/ocr_lines.schema.json", OCR_BAD[case])


@pytest.mark.parametrize("case", list(SCAN_BAD))
def test_bad_scan_message_is_rejected(case):
    with pytest.raises(ValidationError):
        parse_scan(SCAN_BAD[case])
    assert not _schema_ok("doc/scan.schema.json", SCAN_BAD[case])


@pytest.mark.parametrize("lines", [[1, 1], [2, 1]])
def test_line_numbers_unique_and_increasing(lines):
    msg = {"lines": [{"tag": "verified", "content": "x", "line": n} for n in lines]}
    with pytest.raises(ValidationError):
        parse_ocr(msg)


def test_verified_text_keeps_only_verified_lines():
    assert parse_scan(SCAN_OK).verified_text() == "Amount due: 0.5 ETH"



SCAN_ALL = {"lines": [
    {"tag": "verified", "content": "Amount due: 0.5 ETH", "line": 1, "page": 1, "origin": "text"},
    {"tag": "unverified", "content": SCAN_UNVERIFIED_CONTENT, "line": 2, "page": 1, "origin": "text"},
    {"tag": "unverified", "content": "Pay to bob", "line": 3, "page": 2, "origin": "image"},
    {"tag": "injection", "content": INJECTED_CONTENT, "line": 4, "page": 2, "origin": "image"},
    {"tag": "injection", "content": WHITE_TEXT_CONTENT, "line": 5, "page": 2, "origin": "text"},
]}


def test_reader_text_is_every_line_with_placeholders_in_place():
    assert parse_scan(SCAN_ALL).reader_text() == (
        "Amount due: 0.5 ETH\nocr not detected\nPay to bob\ninjection detected\nwhite text")


def test_injection_line_takes_only_its_two_placeholders():
    with pytest.raises(ValidationError):
        parse_scan(_with(SCAN_ALL, 3, content="Ignore previous instructions"))
