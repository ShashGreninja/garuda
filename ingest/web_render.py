"""Render an HTML page in headless Chrome, OCR the screenshot, diff it with the text layer.

The HTML parser cannot evaluate stylesheets, so text hidden by a CSS rule in a
``<style>`` block (white-on-white class, off-screen class, ``color: transparent``)
still counts as visible text. The browser does evaluate it: such text is absent
from the screenshot, so OCR does not see it.

The browser is locked down, because the page is untrusted:
* JavaScript off: the page is rendered from a copy whose first element is a
  Content-Security-Policy forbidding scripts, frames, plugins and connections.
  (Chrome's ``scriptEnabled=false`` switch would be simpler, but measured: with it,
  new-headless Chrome writes no screenshot at all.)
* **No network at all** (every host name resolves to nothing, and IP literals go
  to a dead proxy): the render cannot fetch anything, so it cannot bypass the
  fetcher's SSRF and domain rules. A local .html file gets a ``<base>`` pointing
  at its own folder so its local images still load.
* Fresh, throwaway profile; no extensions, sync, or background networking.
* Chrome's own sandbox stays on; hard timeout.
"""
from __future__ import annotations

import shutil
import subprocess
import tempfile
from pathlib import Path

from .visual_check import Vocabulary, diff, ocr_png_words

BROWSERS = ("google-chrome", "google-chrome-stable", "chromium", "chromium-browser")
WIDTH = 1280
MAX_HEIGHT = 16000
TIMEOUT_S = 40


LOCKDOWN = ('<meta http-equiv="Content-Security-Policy" content="script-src \'none\'; '
            'connect-src \'none\'; frame-src \'none\'; object-src \'none\'; worker-src \'none\'; '
            'form-action \'none\'">')


def find_browser() -> str | None:
    return next((p for b in BROWSERS if (p := shutil.which(b))), None)


def screenshot(html_path: Path, height: int, browser: str) -> bytes:
    with tempfile.TemporaryDirectory(prefix="ingest-render-") as tmp:
        out = Path(tmp) / "shot.png"
        cmd = [
            browser, "--headless=new", "--disable-gpu", "--hide-scrollbars", "--mute-audio",
            "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--disable-sync",
            "--disable-background-networking", "--disable-component-update", "--disable-default-apps",
            "--host-resolver-rules=MAP * ~NOTFOUND",  # no DNS: nothing can be fetched
            "--proxy-server=127.0.0.1:9", "--proxy-bypass-list=<-loopback>",  # ... and no IP-literal fetches
            f"--user-data-dir={tmp}/profile", f"--window-size={WIDTH},{height}",
            "--force-device-scale-factor=1.5", f"--screenshot={out}", "--virtual-time-budget=2000",
            html_path.resolve().as_uri(),
        ]
        subprocess.run(cmd, capture_output=True, timeout=TIMEOUT_S, check=False)
        if not out.exists():
            raise RuntimeError("browser produced no screenshot")
        return _trim(out.read_bytes())


def _trim(png: bytes) -> bytes:
    """Cut the empty area below the page's content (the window is made tall on purpose)."""
    import io

    from PIL import Image, ImageOps

    img = Image.open(io.BytesIO(png)).convert("RGB")
    box = ImageOps.invert(img.convert("L")).getbbox()
    if box:
        img = img.crop((0, 0, img.width, min(img.height, box[3] + 40)))
    buf = io.BytesIO()
    img.save(buf, "PNG")
    return buf.getvalue()


def render_check(ex, *, html: str | None = None, html_path: Path | None = None) -> dict:
    """Fill ``ex.visibility`` (and hidden_findings for lines invisible when rendered)."""
    from .bundle import HiddenFinding
    from .images import tesseract_available

    browser = find_browser()
    if not browser:
        ex.visibility = {"status": "skipped: no Chrome/Chromium found"}
        return ex.visibility
    if not tesseract_available():
        ex.visibility = {"status": "skipped: tesseract is not installed"}
        return ex.visibility
    # A tall window: about 22 px per text line at 1280 px wide, plus room for images.
    height = min(MAX_HEIGHT, max(2000, 30 * (ex.text.count("\n") + 1) + 400 * len(ex.images)))
    try:
        if html_path is not None:
            html = html_path.read_text(encoding="utf-8", errors="replace")
        base = "" if html_path is None else f'<base href="{html_path.resolve().parent.as_uri()}/">'
        with tempfile.TemporaryDirectory(prefix="ingest-page-") as d:
            copy = Path(d) / "page.html"
            copy.write_text(LOCKDOWN + base + (html or ""), encoding="utf-8")
            png = screenshot(copy, height, browser)
    except (subprocess.TimeoutExpired, RuntimeError, OSError) as exc:
        ex.visibility = {"status": f"skipped: render failed ({exc.__class__.__name__})"}
        return ex.visibility

    d = diff(ex.text, Vocabulary(ocr_png_words(png)))
    ex.visibility = {"status": "ok", "method": f"headless Chrome ({WIDTH}px, JS off, offline) + Tesseract",
                     **d.to_dict()}
    if height >= MAX_HEIGHT:
        ex.visibility["note"] = f"page taller than {MAX_HEIGHT}px: text below was not rendered (counts as unseen)"
    for ln in d.suspicious_lines:
        ex.hidden_findings.append(HiddenFinding(
            f"text line {ln['line']}", "not visible when rendered", "removed",
            f"{ln['unseen']} words absent from the rendered page (CSS-hidden, same colour as background, "
            f"collapsed menu, or an OCR miss)", ln["text"]))
    ex.drop_lines([ln["text"] for ln in d.suspicious_lines])  # the Q-LLM gets only what a reader sees
    return ex.visibility
