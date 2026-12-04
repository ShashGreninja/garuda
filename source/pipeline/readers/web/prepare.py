"""Prepare a web page: URL -> fetch -> browser check -> lines -> injection check -> safety decision.

  in the reader child (`python -m pipeline.readers.web`), web_lines:
    fetch.safe_fetch(url)          HTTPS, public addresses, same site on redirects, size/time caps
      -> browser.render(page)      Playwright Chromium, page JS off: which text a person sees
      -> page.page_lines(...)      tagged lines (verified / unverified / ocr_only / white_text),
                                   plus the copy the model scores (look-alike letters folded)
  in the session (D106):
    web model worker               verdict on the folded lines (injection/web_worker.py)
      -> finish_web(...)           prepare_message with that verdict: decide.py (same formula and
                                   levels as documents), sanitise, secret scan, the page's notes
      -> a plain JSON "prepared page"

The reader child runs in its own short process. Fails closed: a page that
can't be fetched, or that the browser can't check, is never read; the result says why
(code E_WEB_UNAVAILABLE) without any page text.
"""
from __future__ import annotations

import hashlib
import json
from urllib.parse import urlsplit

from ...core.doc_contract import DocMessage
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


def web_lines(url: str, *, fetch=safe_fetch, render_page=render, ocr=_ocr) -> dict:
    """Fetch, check in the browser and cut into tagged lines; no injection check yet.

    {"ok": true, "stage": "lines", "name", "message", "classifier_input", "extras"}: everything
    finish_web needs, as plain JSON (the web model's worker scores it in another process, D104),
    or the unavailable result."""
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
    notes = []
    if page.redirects:
        notes.append(f"it redirected to {page.final_url}")
    if rendered.truncated:
        notes.append("the page is very long: text below the first 16,000 pixels was checked as not visible")
    if pl.dropped_duplicates:
        notes.append(f"{pl.dropped_duplicates} hidden line(s) only repeated visible text and were dropped")
    extras = {"host": final_host, "url": page.final_url, "sha256": hashlib.sha256(page.body).hexdigest(),
              "homoglyphs": [h["word"] for h in pl.norm.homoglyphs],
              "homoglyph_report": [{"word": h["word"], "lookalikes": h["lookalikes"]} for h in pl.norm.homoglyphs[:20]],
              "notes": notes, "hidden_reasons": dict(rendered.hidden), "title": pl.title[:200]}
    return {"ok": True, "stage": "lines", "name": final_host, "message": pl.msg.model_dump(mode="json"),
            "classifier_input": [fold_homoglyphs(ln.content) for ln in pl.msg.lines], "extras": extras}


def finish_web(lines: dict, level: str, verdict) -> dict:
    """web_lines' result and the web model's verdict on its `classifier_input` -> the prepared
    page: the safety decision, sanitising, secret scan, the page's own notes."""
    if not lines.get("ok"):
        return lines
    msg = DocMessage.model_validate_json(json.dumps(lines["message"]))
    ex = lines["extras"]
    out = prepare_message(msg, level, lines["name"], label="Web page", verdict=verdict)
    if not out.get("ok"):
        return out
    extra = []
    for h in ex["homoglyph_report"]:
        chars = ", ".join(f"{c['char']} {c['codepoint']} {c['alias']}" for c in h["lookalikes"])
        extra.append(f"  - look-alike letters in \"{h['word']}\" ({chars}); not counted in the risk score")
    extra += [f"  - {n}" for n in ex["notes"]]
    out.update(kind="web", host=ex["host"], url=ex["url"], path=ex["url"], sha256=ex["sha256"],
               homoglyphs=ex["homoglyphs"], notes=ex["notes"], hidden_reasons=ex["hidden_reasons"], title=ex["title"])
    if extra:
        out["report_text"] = out["report_text"] + "\n" + "\n".join(extra)
    if ex["homoglyphs"] and out.get("band") == "proceed":
        out["band"] = "report"        # the user is shown the look-alike words (no effect on S)
    return out


__all__ = ["finish_web", "unavailable", "web_lines"]
