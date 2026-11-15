"""Prepare a web page: URL -> fetch -> browser check -> lines -> injection check -> safety decision.

    fetch.safe_fetch(url)          HTTPS, public addresses, same site on redirects, size/time caps
      -> browser.render(page)      Playwright Chromium, page JS off: which text a person sees
      -> page.page_lines(...)      tagged lines (verified / unverified / ocr_only / white_text)
      -> prepare_message(...)      the document path: classifier (look-alike letters folded in
                                   its copy), decide.py (same formula and levels), sanitise,
                                   secret scan
      -> a plain JSON "prepared page"

Runs in its own short process (`python -m pipeline.readers.web`). Fails closed: a page that
can't be fetched, or that the browser can't check, is never read; the result says why
(code E_WEB_UNAVAILABLE) without any page text.
"""
from __future__ import annotations

import hashlib
from urllib.parse import urlsplit

from ...core.errors import PipelineError
from ..document.prepare import prepare_message
from .browser import BrowserUnavailable, render
from .fetch import PAGE_POLICY, FetchError, safe_fetch
from .normalize import fold_homoglyphs
from .page import page_lines


def unavailable(name: str, detail: str) -> dict:
    e = PipelineError("E_WEB_UNAVAILABLE", name=name, detail=detail)
    return {"ok": False, "file": name, "kind": "web", "code": e.code, "message": e.message, "memory": e.memory}


def _ocr(data: bytes) -> str:
    from ...ocr.extract import ocr_bytes
    return ocr_bytes(data)


def prepare_web(url: str, level: str, *, scorer=None, fetch=safe_fetch, render_page=render, ocr=_ocr) -> dict:
    """The prepared page as a dict. Never raises for page problems."""
    host = (urlsplit(url).hostname or url).lower()
    try:
        page = fetch(url, PAGE_POLICY)
    except FetchError as exc:
        return unavailable(host, str(exc))
    final_host = (urlsplit(page.final_url).hostname or host).lower()
    try:
        rendered = render_page(page)
    except BrowserUnavailable as exc:
        return unavailable(final_host, str(exc))
    pl = page_lines(rendered, page.final_url, final_host, ocr)
    folded = [fold_homoglyphs(ln.content) for ln in pl.msg.lines]
    out = prepare_message(pl.msg, level, final_host, scorer=scorer, classifier_input=folded, label="Web page")
    if not out.get("ok"):
        return out
    words = [h["word"] for h in pl.norm.homoglyphs]
    notes = []
    if page.redirects:
        notes.append(f"it redirected to {page.final_url}")
    if rendered.truncated:
        notes.append("the page is very long: text below the first 16,000 pixels was checked as not visible")
    if pl.dropped_duplicates:
        notes.append(f"{pl.dropped_duplicates} hidden line(s) only repeated visible text and were dropped")
    extra = []
    for h in pl.norm.homoglyphs[:20]:
        chars = ", ".join(f"{c['char']} {c['codepoint']} {c['alias']}" for c in h["lookalikes"])
        extra.append(f"  - look-alike letters in \"{h['word']}\" ({chars}); not counted in the risk score")
    extra += [f"  - {n}" for n in notes]
    out.update(kind="web", host=final_host, url=page.final_url, path=page.final_url,
               sha256=hashlib.sha256(page.body).hexdigest(), homoglyphs=words, notes=notes,
               hidden_reasons=rendered.hidden, title=pl.title[:200])
    if extra:
        out["report_text"] = out["report_text"] + "\n" + "\n".join(extra)
    if words and out.get("band") == "proceed":
        out["band"] = "report"        # the user is shown the look-alike words (no effect on S)
    return out


__all__ = ["prepare_web", "unavailable"]
