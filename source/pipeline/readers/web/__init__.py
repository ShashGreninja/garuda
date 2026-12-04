"""Web pages: a URL the user typed -> $webN -> fetched and checked when the message arrives ->
read by the Q-LLM only when the program calls fetch_web("$webN").

    urls.py       find web addresses in typed text (with or without https://)
    fetch.py      locked-down HTTPS fetcher (SSRF rules, same site on redirects, caps)
    browser.py    Playwright Chromium, page JS off: which text a person can see
    page.py       the checked page -> tagged lines (verified / unverified / ocr_only / white_text)
    normalize.py  NFKC, invisible characters, emoji; look-alike letters flagged and folded
                  for the classifier only
    prepare.py    the whole path, ending in the document safety decision (same formula)

Docs: docs/pipeline/new/WEB.md.
"""
from __future__ import annotations

AVAILABLE = True

__all__ = ["AVAILABLE"]
