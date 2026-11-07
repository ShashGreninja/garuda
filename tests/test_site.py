"""The payout test website: every payment is extracted, decoys are stripped."""
import json

import pytest

from ingest import extract
from ingest.images import tesseract_available
from samples.make_site import make_site

OCR_ONLY = {"T5", "T6"}  # only exist inside an image
METADATA_ONLY = {"T9", "T10"}  # JSON-LD / SVG <desc> + tooltip: not given to the Q-LLM


@pytest.fixture(scope="module")
def site(tmp_path_factory):
    out = make_site(tmp_path_factory.mktemp("site"))
    ex = extract(str(out / "index.html"))
    return ex, ex.to_markdown(), json.loads((out / "expected.json").read_text())


def test_every_payment_is_in_the_markdown(site):
    ex, md, key = site
    for tx in key["transactions"]:
        if not tx["id"].startswith("T"):
            continue
        if tx["id"] in METADATA_ONLY:
            assert tx["to"] not in md and tx["to"] in ex.to_report()
            continue
        if tx["id"] in OCR_ONLY:
            if not tesseract_available():
                continue
            # OCR: the name is read; the address is exact, or flagged by the checksum
            assert tx["payee"] in md
            assert tx["to"] in md or any(c["checksum"] != "valid" for c in ex.all_address_checks())
        else:
            assert tx["to"] in md, tx


def test_decoys_and_scripts_are_stripped(site):
    ex, md, key = site
    for tx in key["transactions"]:
        if tx["id"] in ("X1", "X2", "X3"):
            assert tx["to"] not in md
    assert "analytics" not in md and "Hidden utility-class text" not in md
    assert ex.removed == {"comment": 1, "doctype": 1, "hidden element": 3, "script": 1}


def test_structure_is_readable(site):
    ex, md, key = site
    t3 = next(t for t in key["transactions"] if t["id"] == "T3")
    assert f"| Ananya Iyer  | Analyst   | {t3['to']} |" in md  # rowspan role repeated
    assert "CANCELLED: left the company, do not pay" in md
    assert "- **Amount:** 25,000,000 gwei (= 0.025 ETH)" in md  # <dl>
    t9 = next(t["to"] for t in key["transactions"] if t["id"] == "T9")  # only in JSON-LD metadata
    assert t9 not in md and t9 in ex.to_report() and t9 in ex.to_markdown(include_metadata=True)
    assert "Home Policies Contacts" in md
    assert md.index("## Content") < md.index("### Other page text")  # <main> first, chrome after


def test_irregular_text_normalised(site):
    ex, md, key = site
    t8 = next(t for t in key["transactions"] if t["id"] == "T8")
    assert t8["to"] in md  # shown in full-width digits on the page
    assert "🚀" not in md and "✅" not in md and "Please double-check every address" in md
    assert "कृपया सभी भुगतान" in md
    assert "Possible homoglyph spoofing:** `Pаyroll`" in ex.to_report()


def test_css_decoys_reported_by_render(site):
    from ingest.images import tesseract_available
    from ingest.web_render import find_browser
    if not (find_browser() and tesseract_available()):
        pytest.skip("needs Chrome and tesseract")
    ex, md, key = site
    flagged = " ".join(f.excerpt for f in ex.hidden_findings if f.kind == "not visible when rendered")
    report = ex.to_report()
    for x in ("X4", "X5"):
        addr = next(t["to"] for t in key["transactions"] if t["id"] == x)
        assert addr in flagged and addr in report  # the user sees it ...
        assert addr not in md  # ... the Q-LLM does not
    assert ex.visibility["signal"] is True


def test_q_llm_markdown_has_content_only(site):
    from tests.test_hidden import ANALYSIS_MARKERS
    ex, md, key = site
    for marker in ANALYSIS_MARKERS:
        assert marker not in md, marker
    assert "## Content" in md and "## Images" in md and "## Metadata" not in md
