"""Render HTML in a locked-down headless browser, OCR the screenshot, drop lines nobody can see.

Adapted from branch f0101_web_extract_and_detect_cpy_paste (ingest/web_render.py + visual_check.py).
The stdlib HTML parser cannot evaluate stylesheets, so text hidden by a CSS rule in a <style> block
(white-on-white class, off-screen class, color: transparent) still looks visible to it. The browser
does evaluate it, so that text is absent from the screenshot and OCR does not see it.

Browser lockdown (the page is untrusted):
* a Content-Security-Policy <meta> is inserted first: no scripts, frames, plugins, connections, forms
* no network at all: every host name resolves to nothing, IP literals go to a dead proxy
* throwaway profile, no extensions/sync/background networking; Chrome's own sandbox stays on; timeout

A line is treated as hidden when at least 75% of its words (3+ letters, hex excluded) are not in the
OCR vocabulary. Hidden lines are removed from what the Q-LLM reads and reported through the same
_hidden_finding as PDF/HTML hidden text, so hidden payment data or instructions block the document.

Limits: one 1280x3000 viewport (content below is not checked, noted in the findings); OCR misses on
decorative fonts can remove a genuine line (it is listed in the findings, never silently lost).
"""
from __future__ import annotations

import difflib
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

LOCKDOWN = ('<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; img-src data:; '
            'style-src \'unsafe-inline\'; script-src \'none\'; connect-src \'none\'; frame-src \'none\'; '
            'object-src \'none\'; form-action \'none\'">')
CANDIDATES = [
    os.environ.get("RENDER_BROWSER", ""),
    "google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "msedge",
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
    r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
]
WIDTH, HEIGHT, TIMEOUT_S = 1280, 3000, 40
_TOKEN = re.compile(r"[^\W_]{3,}", re.UNICODE)
_HEXISH = re.compile(r"^(0x)?[0-9a-fA-F]{8,}$")


def find_browser() -> str | None:
    for c in CANDIDATES:
        if not c:
            continue
        if os.path.isfile(c):
            return c
        found = shutil.which(c)
        if found:
            return found
    return None


def words(text: str) -> list[str]:
    return [w.lower() for w in _TOKEN.findall(text) if not _HEXISH.match(w)]


def screenshot(html: str, browser: str) -> bytes:
    with tempfile.TemporaryDirectory(prefix="render-") as tmp:
        page = Path(tmp) / "page.html"
        page.write_text(LOCKDOWN + html, encoding="utf-8")
        out = Path(tmp) / "shot.png"
        cmd = [browser, "--headless=new", "--disable-gpu", "--hide-scrollbars", "--mute-audio", "--no-first-run",
               "--no-default-browser-check", "--disable-extensions", "--disable-sync",
               "--disable-background-networking", "--disable-component-update", "--disable-default-apps",
               "--host-resolver-rules=MAP * ~NOTFOUND", "--proxy-server=127.0.0.1:9",
               "--proxy-bypass-list=<-loopback>", f"--user-data-dir={tmp}/profile",
               f"--window-size={WIDTH},{HEIGHT}", f"--screenshot={out}", "--virtual-time-budget=2000",
               page.resolve().as_uri()]
        subprocess.run(cmd, capture_output=True, timeout=TIMEOUT_S, check=False)
        if not out.exists():
            raise RuntimeError("browser produced no screenshot")
        return out.read_bytes()


def unseen_share(line: str, vocab: set[str], blob: str) -> tuple[float, int]:
    """Share of the line's words the OCR did not see. RapidOCR often drops spaces ("Paytowallet:"), so a
    word also counts as seen when it occurs inside the space-free OCR text."""
    ws = words(line)
    if not ws:
        return 0.0, 0
    missing = [w for w in ws if w not in vocab and w not in blob
               and not difflib.get_close_matches(w, vocab, n=1, cutoff=0.75)]
    return len(missing) / len(ws), len(ws)


def render_check(doc, html: str, lines: list[str], cfg, ocr_png, hidden_finding) -> list[str]:
    """Return the lines a human can see; report and drop the rest. Never raises: a failed check is a note."""
    if os.environ.get("RENDER_CHECK", "1") == "0":
        doc.add("render_check", "info", "Rendered-page check disabled (RENDER_CHECK=0): CSS-hidden text is not detected.")
        return lines
    browser = find_browser()
    if not browser:
        doc.add("render_check", "info", "No Chrome/Edge found: text hidden by stylesheets cannot be detected. "
                "Install one or set RENDER_BROWSER.")
        return lines
    try:
        png = screenshot(html, browser)
        rows = ocr_png(png)
        vocab = {w for row in rows for w in words(row)}
        blob = re.sub(r"\s+", "", " ".join(rows)).lower()
    except Exception as exc:  # noqa: BLE001 - the check is best effort, its absence is reported
        doc.add("render_check", "warn", f"Rendered-page check failed ({type(exc).__name__}); CSS-hidden text not checked.")
        return lines
    if not vocab:
        doc.add("render_check", "warn", "Rendered page produced no OCR text; CSS-hidden text not checked.")
        return lines
    kept = []
    for ln in lines:
        share, n = unseen_share(ln, vocab, blob)
        if n >= 2 and share >= 0.75:
            hidden_finding(doc, ln, "not visible in the rendered page (hidden by a stylesheet?)", None)
        else:
            kept.append(ln)
    return kept
