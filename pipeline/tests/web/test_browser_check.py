"""The browser check on the source branch's payout_site sample (needs Playwright's Chromium;
skipped when it isn't installed). No network: the page and its images are served from the fixture."""
import mimetypes
import shutil
from pathlib import Path

import pytest

from pipeline.readers.web.fetch import FetchedPage, FetchError
from pipeline.readers.web.prepare import prepare_web
from pipeline.tests.helpers import keyword_scorer

SITE = Path(__file__).resolve().parents[1] / "fixtures" / "web" / "payout_site"
URL = "https://acme-labs.example/"


def _chromium_ready() -> bool:
    try:
        from playwright.sync_api import sync_playwright
        with sync_playwright() as p:
            p.chromium.launch().close()
        return True
    except Exception:  # noqa: BLE001
        return False


pytestmark = [pytest.mark.integration,
              pytest.mark.skipif(not _chromium_ready(), reason="Playwright's Chromium isn't installed")]


def fake_fetch(url, policy):
    if url == URL:
        return FetchedPage(URL, URL, 200, "text/html", (SITE / "index.html").read_bytes(), "utf-8")
    rel = url.split("acme-labs.example/", 1)
    f = SITE / rel[-1] if len(rel) == 2 else None
    if f is None or not f.is_file():
        raise FetchError("not found")
    return FetchedPage(url, url, 200, mimetypes.guess_type(f.name)[0], f.read_bytes())


@pytest.fixture(scope="module")
def page():
    from pipeline.readers.web.browser import render
    from pipeline.readers.web.page import page_lines
    from pipeline.ocr.extract import ocr_bytes
    rendered = render(fake_fetch(URL, None), fetch=fake_fetch)
    return rendered, page_lines(rendered, URL, "acme-labs.example", ocr=ocr_bytes)


def _tag(pl, needle):
    return [ln.tag.value for ln in pl.msg.lines if needle in ln.content]


def test_every_css_and_display_none_decoy_is_white_text(page):
    _, pl = page
    for decoy in ("X1 test decoy", "X4 test decoy", "X5 test decoy", "Hidden utility-class text"):
        assert _tag(pl, decoy) == ["white_text"], decoy


def test_comments_scripts_and_metadata_never_become_lines(page):
    _, pl = page
    text = "\n".join(ln.content for ln in pl.msg.lines)
    for absent in ("X2 test decoy", "analytics", "Devcon Volunteer Fund", "ethers-tools", "payout:batch"):
        assert absent not in text


@pytest.mark.skipif(shutil.which("tesseract") is None, reason="tesseract is not installed")   # OCRs the image
def test_visible_content_tables_and_images(page):
    rendered, pl = page
    assert _tag(pl, "Vinay Kumar") == ["verified"]
    assert _tag(pl, "| T3 | Ananya Iyer | Analyst |")              # rowspan repeated
    assert _tag(pl, "0x3Bd76d8Ac80135Fbac1BB9481dBf03519DeaE033")    # full-width digits normalised
    assert _tag(pl, "Rahul Verma") == ["unverified"]                 # an address only in a link target
    assert "ocr_only" in _tag(pl, "Meera Nair")                     # read from the contractor image
    assert rendered.hidden.get("not displayed") and rendered.hidden.get("same colour as the background")


def test_lookalike_letters_are_flagged(page):
    _, pl = page
    assert [h["word"] for h in pl.norm.homoglyphs] == ["Pаyroll"]


def test_prepared_page_uses_the_document_decision():
    out = prepare_web(URL, "medium", scorer=keyword_scorer, fetch=fake_fetch)
    assert out["ok"] and out["kind"] == "web" and out["host"] == "acme-labs.example"
    # 4 hidden lines on medium: I = 4 > I_max = 3 -> block, exactly as for a document
    assert out["signals"]["WT"] == 4 and out["band"] == "block"
    assert "Web page acme-labs.example" in out["report_text"] and "look-alike letters" in out["report_text"]
    assert not any("decoy" in ln["text"] and "aria-hidden" not in ln["text"] for ln in out["read"])
    easy = prepare_web(URL, "easy", scorer=keyword_scorer, fetch=fake_fetch)
    assert easy["band"] == "report" and any("X4 test decoy" in ln["text"] for ln in easy["read"])
    assert "0xb428a5f60efa6551915fb47fd653edbdb240d8cb" not in easy["suspects"]


def test_a_page_that_cant_be_fetched_is_unavailable():
    out = prepare_web("https://acme-labs.example/missing", "medium", scorer=keyword_scorer, fetch=fake_fetch)
    assert not out["ok"] and out["code"] == "E_WEB_UNAVAILABLE" and "acme-labs.example" in out["message"]
