"""Page or paste -> the lines the web model scores, through the wallet's own reader code.

One function decides the model's text, `model_text`, and the dataset, training and the wallet
all use it, so they never drift apart:
  1. lines come from `pipeline/readers/web/page.py` (pages) or `readers/paste/prepare.py`
     (pastes), already normalised by `normalize.py` (NFKC, invisible characters removed);
  2. look-alike letters are folded to Latin (`fold_homoglyphs`), as `prepare_web` does;
  3. wallet addresses become "[wallet]" (`injection.classifier.mask`).
Pastes are folded too: the web model is trained that way, so the wallet must fold pastes for
it as well (today `prepare_paste` passes unfolded lines; change it when wiring the model in).

Two ways to render a page:
  - `plain`: `page_lines` straight on the HTML. No CSS and no browser, so nothing is marked
    hidden and every line is `verified` (or `unverified` for a data link). Used for the bulk
    (Common Crawl records come without their stylesheets anyway). The model never sees the
    line tags, so the text it is trained on is the same, except that a hidden line repeating
    a visible one is kept here where the browser path would drop it.
  - `browser`: the wallet's real path (`browser.render`, page JS off) with every subresource
    refused, for the live crawl and the end-to-end sample.
"""
from __future__ import annotations

from dataclasses import dataclass
from urllib.parse import urlsplit, urlunsplit

from pipeline.injection.classifier import mask
from pipeline.readers.paste.prepare import paste_message
from pipeline.readers.web.browser import Rendered, render
from pipeline.readers.web.fetch import FetchedPage, FetchError, registrable_domain
from pipeline.readers.web.normalize import fold_homoglyphs
from pipeline.readers.web.page import page_lines

PLAIN_IMG_ATTR = "data-wi-img"     # page_lines needs one; plain rendering has no images


@dataclass(frozen=True)
class Line:
    text: str    # exactly what the model sees
    tag: str     # the reader's tag (verified, unverified, ocr_only, white_text, hidden_ui)


def model_text(content: str) -> str:
    """A reader line's content -> the model's input text."""
    return mask(fold_homoglyphs(content))


def https_url(url: str) -> str:
    """The URL with an https scheme (Common Crawl holds http pages; the browser path wants https)."""
    parts = urlsplit(url)
    return urlunsplit(("https", parts.netloc, parts.path or "/", parts.query, ""))


def domain_of(url: str) -> str:
    """The registrable domain (the split key): acme.org for https://www.acme.org/x."""
    host = (urlsplit(url).hostname or "").lower().rstrip(".")
    return registrable_domain(host) if host else ""


def _no_subresources(url, policy):
    raise FetchError("offline render: stylesheets and images are not loaded")


def page_from_html(html: bytes | str, url: str, *, mode: str = "plain", charset: str | None = None,
                   renderer=render) -> list[Line]:
    """HTML of one page -> its model lines, in reading order (main region first)."""
    url = https_url(url)
    host = (urlsplit(url).hostname or "page").lower()
    if mode == "plain":
        text = html.decode(charset or "utf-8", errors="replace") if isinstance(html, bytes) else html
        rendered = Rendered(html=text, img_attr=PLAIN_IMG_ATTR)
    elif mode == "browser":
        body = html.encode("utf-8") if isinstance(html, str) else html
        page = FetchedPage(requested_url=url, final_url=url, status=200, content_type="text/html",
                           body=body, charset=charset or "utf-8")
        rendered = renderer(page, fetch=_no_subresources)
    else:
        raise ValueError(f"unknown render mode {mode!r}")
    pl = page_lines(rendered, url, host, ocr=None)
    return [Line(model_text(ln.content), str(ln.tag)) for ln in pl.msg.lines]


def paste_lines(text: str) -> list[Line]:
    """A paste -> its model lines (tables become Markdown rows, as in the wallet)."""
    if not text.strip():
        return []
    msg = paste_message(text, "paste")
    return [Line(model_text(ln.content), str(ln.tag)) for ln in msg.lines]


__all__ = ["Line", "domain_of", "https_url", "model_text", "page_from_html", "paste_lines"]
