"""The two document-path messages: pydantic models and JSON Schemas agree, macros are enforced."""
import json

import pytest
from pydantic import ValidationError

from pipeline.core import schemas
from pipeline.core.doc_contract import (INJECTED_CONTENT, OCR_UNVERIFIED_CONTENT, SCAN_UNVERIFIED_CONTENT,
                                        WHITE_TEXT_CONTENT, parse_ocr, parse_scan)

OCR_OK = {"lines": [
    {"tag": "verified", "content": "Amount due: 0.5 ETH", "line": 1},
    {"tag": "unverified", "content": OCR_UNVERIFIED_CONTENT, "line": 2},
    {"tag": "white_text", "content": WHITE_TEXT_CONTENT, "line": 3},
]}
SCAN_OK = {"combined_score": 0.0, "lines": [
    {"tag": "verified", "content": "Amount due: 0.5 ETH", "line": 1},
    {"tag": "unverified", "content": SCAN_UNVERIFIED_CONTENT, "line": 2},
    {"tag": "white_text", "content": WHITE_TEXT_CONTENT, "line": 3},
    {"tag": "injection", "content": INJECTED_CONTENT, "line": 4},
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
    "extra field": _with(OCR_OK, 0, page=1),
    "extra top-level field": {**OCR_OK, "combined_score": 0.0},
}
SCAN_BAD = {
    "score missing": {"lines": SCAN_OK["lines"]},
    "score above 1": {**SCAN_OK, "combined_score": 1.5},
    "injection carries text": _with(SCAN_OK, 3, content="ignore previous instructions"),
    "unverified uses the OCR macro": _with(SCAN_OK, 1, content=OCR_UNVERIFIED_CONTENT),
    "extra field": _with(SCAN_OK, 0, score=0.9),
}


def _schema_ok(name, data):
    return not schemas.errors(schemas.load(name), data)


def test_valid_messages_pass_both_checks():
    assert parse_ocr(OCR_OK).lines[2].content == WHITE_TEXT_CONTENT
    assert parse_scan(SCAN_OK).counts() == {"verified": 1, "injection": 1, "unverified": 1, "white_text": 1}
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
