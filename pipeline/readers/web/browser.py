"""The browser check: which text on a fetched page a person can actually see.

Replaces the source branch's screenshot + OCR diff (ingest/web_render.py, visual_check.py)
with an element check in Playwright's own pinned headless Chromium (spike measured on
branch f010104: the page's scripts don't run, our check does, all CSS tricks in the
branch's payout_site sample were caught, under a second a page).

How:
  1. The page is opened in Chromium with JavaScript OFF for the page. The HTML we already
     fetched is served from memory; the page's own stylesheets and images are fetched only
     through our safe fetcher (fetch.py: HTTPS, public addresses, size and time caps, a
     count cap); every other request (scripts, fonts, frames, XHR, media) is refused.
  2. Our check runs in the page (Playwright evaluates it even with page JS off). For every
     text node it asks the browser: is it laid out at all, visibility, cumulative opacity,
     font size under 4 px, transparent colour, the same colour as the background under it,
     off the page, clipped away by an overflow box (screen-reader-only text), or covered by
     an opaque element. Hidden text is wrapped in private-use marker characters: one pair for
     text hidden the way page furniture is (no layout box, visibility, clipping, a tiny box)
     inside a menu, navigation, dialog, closed <details>, popover or an element a control
     opens (aria-controls, popovertarget, data-bs-target), another pair for everything else
     (D48). Colour, transparency, tiny text, off-page and covered text always use the second.
     Screen-reader-only text (the sr-only / visually-hidden pattern: a clipped box of at most
     2 x 2 px) uses the first pair when it is a known accessibility phrase ("opens in a new
     tab", "skip to content", "external link", ...) or at most 3 words with no digit, address
     or ENS name (D107); longer screen-reader text still counts. Either way it is withheld from
     the Q-LLM and scored by the classifier, and a flagged line counts as injection.
  3. Visible images (24 px or more) are listed with the bytes the browser loaded, for OCR.
  4. The marked DOM is serialised and handed to page.py, which turns it into tagged lines.

Fails closed: if Chromium can't start, the page is not read (no unchecked page reaches a
model). `ensure_installed()` downloads the pinned Chromium the first time it is needed.
"""
from __future__ import annotations

import base64
import secrets
import subprocess
import sys
from dataclasses import dataclass, field

from .fetch import IMAGE_POLICY, STYLE_POLICY, FetchError, FetchedPage, safe_fetch

NO_SANDBOX = ("warning: Chromium's own sandbox can't start here (on Linux it needs user namespaces, which "
              "Ubuntu 24.04 restricts); the page is checked with it off, inside the pipeline's sandbox")


def launch(chromium, error_type):
    """Headless Chromium with its own sandbox on where it can start (D125), so a page that breaks
    the renderer is held by Chromium as well as by the pipeline's Landlock or Seatbelt sandbox.
    Where it can't (Linux without unprivileged user namespaces, or nested in Seatbelt), it falls
    back to the sandbox off, as before D125, and says so on stderr (the pipeline log)."""
    try:
        return chromium.launch(headless=True, chromium_sandbox=True)
    except error_type as exc:
        if "Executable doesn't exist" in str(exc):
            raise
        print(NO_SANDBOX, file=sys.stderr)
        return chromium.launch(headless=True, chromium_sandbox=False)

HIDDEN_OPEN, HIDDEN_CLOSE = "\ue000", "\ue001"   # hidden text that counts (white_text)
UI_OPEN, UI_CLOSE = "\ue005", "\ue006"           # hidden page furniture: menus, dialogs (hidden_ui, D48)
WIDTH = 1280
MAX_HEIGHT = 16000
NAV_TIMEOUT_MS = 30_000
MAX_STYLESHEETS = 30
MAX_IMAGES = 40
MIN_IMAGE_SIDE = 24
INSTALL_TIMEOUT_S = 900


class BrowserUnavailable(Exception):
    """Chromium is missing or can't start. The message says what to do; it holds no page text."""


@dataclass
class Rendered:
    html: str                                   # the DOM with hidden text marked
    img_attr: str                               # attribute naming each visible image's index
    images: dict[int, bytes] = field(default_factory=dict)   # index -> bytes, for OCR
    hidden: dict[str, int] = field(default_factory=dict)     # reason -> count of hidden text nodes
    loaded: dict[str, int] = field(default_factory=dict)     # stylesheets / images loaded, refused
    truncated: bool = False


def ensure_installed(echo=None) -> None:
    """Download Playwright's pinned headless Chromium if it isn't there yet (a no-op, well under
    a second, when it is). `echo(text)` is told before a download starts."""
    probe = subprocess.run([sys.executable, "-m", "playwright", "install", "--dry-run", "chromium", "--only-shell"],
                           capture_output=True, text=True, timeout=60)
    import re
    from pathlib import Path
    locations = re.findall(r"Install location:\s*(\S+)", probe.stdout)
    if locations and all(Path(p).exists() for p in locations):
        return
    if echo:
        echo("Downloading the browser used to check web pages (about 100 MB, only this once)…")
    proc = subprocess.run([sys.executable, "-m", "playwright", "install", "chromium", "--only-shell"],
                          capture_output=True, text=True, timeout=INSTALL_TIMEOUT_S)
    if proc.returncode != 0:
        raise BrowserUnavailable("the browser for checking web pages couldn't be downloaded "
                                 "(check the internet connection and try again)")


_CHECK_JS = r"""
([OPEN, CLOSE, UOPEN, UCLOSE, IMG]) => {
  const strip = s => [OPEN, CLOSE, UOPEN, UCLOSE].reduce((t, m) => t.split(m).join(''), s);
  const REVEALABLE = new Set(['not displayed', 'visibility hidden', 'clipped away', 'tiny box']);
  // Screen-reader-only text (D107): the standard sr-only / visually-hidden box (absolute or fixed,
  // at most 2 x 2 px, overflow hidden) on the text's element or one of its 2 parents. Such text is
  // page furniture only when it is a known accessibility phrase or at most 3 words with no digit,
  // address or ENS name; anything longer still counts.
  const SR_PHRASE = new RegExp('^[\\s(\\[,.:;–—-]*(' + [
    'opens? (in )?(a )?new (browser )?(tab|window)', '(link )?opens in (a )?new (tab|window)',
    'external( link| site| website)?', 'skip to( the)? (main )?(content|navigation|search|footer|menu)',
    'current( page| section| step)?', 'required( field)?', '(close|open|toggle|show|hide)( the)?( main)? (menu|navigation|dialog|search|sidebar)',
    'loading', 'new (tab|window)', 'download( file)?', 'pdf', 'video', 'image', 'permalink', 'copy( link| code)?',
  ].join('|') + ')[\\s)\\].,:;]*$', 'i');
  const srOnly = el => { for (let e = el, k = 0; e && e.nodeType === 1 && k < 3; e = e.parentElement, k++) {
    const cs = getComputedStyle(e), b = e.getBoundingClientRect();
    if ((cs.position === 'absolute' || cs.position === 'fixed') && b.width <= 2 && b.height <= 2 &&
        (cs.overflowX === 'hidden' || cs.overflowY === 'hidden' || cs.overflowX === 'clip')) return true; }
    return false; };
  const srLabel = t => { const x = t.trim().replace(/\s+/g, ' ');
    return SR_PHRASE.test(x) || (x.split(' ').length <= 3 && !/\d|\.eth\b|0x/i.test(x)); };
  const UI_SEL = 'nav, menu, dialog, details, [popover], [role=navigation], [role=menu], [role=menubar], ' +
                 '[role=menuitem], [role=dialog], [role=alertdialog], [role=tooltip], [role=listbox], [role=tabpanel]';
  const opened = id => { const q = CSS.escape(id);
    return !!document.querySelector(`[aria-controls~="${q}"], [popovertarget="${q}"], [data-bs-target="#${q}"], [data-target="#${q}"]`); };
  const inUi = el => { for (let e = el; e && e.nodeType === 1 && e !== document.body; e = e.parentElement) {
    if (e.matches(UI_SEL) || (e.id && opened(e.id))) return true; } return false; };
  const root = document.documentElement;
  const W = Math.max(root.scrollWidth, innerWidth), H = Math.max(root.scrollHeight, innerHeight);
  const SKIP = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'TITLE', 'HEAD']);
  const rgba = s => { const m = (s || '').match(/rgba?\(([^)]+)\)/); if (!m) return null;
    const p = m[1].split(/[ ,\/]+/).filter(Boolean).map(parseFloat); return [p[0], p[1], p[2], p.length > 3 ? p[3] : 1]; };
  const lum = c => { const f = v => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); };
    return 0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2]); };
  const contrast = (a, b) => { const x = lum(a), y = lum(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
  const opacity = el => { let o = 1; for (let e = el; e && e.nodeType === 1; e = e.parentElement) o *= parseFloat(getComputedStyle(e).opacity); return o; };
  const background = el => {   // the colour under the text, or null if an image is behind it
    for (let e = el; e && e.nodeType === 1; e = e.parentElement) {
      const cs = getComputedStyle(e);
      if (cs.backgroundImage && cs.backgroundImage !== 'none') return null;
      const c = rgba(cs.backgroundColor);
      if (c && c[3] > 0.5) return c;
    }
    return [255, 255, 255, 1];
  };
  const clippedAway = (el, rects) => {
    // from the text's own element: an overflow box clips its own text too (a plain sr-only span, D107)
    for (let e = el; e && e !== document.body && e !== root; e = e.parentElement) {
      const cs = getComputedStyle(e);
      if (cs.overflowX !== 'visible' || cs.overflowY !== 'visible' || (cs.clip && cs.clip !== 'auto')) {
        const b = e.getBoundingClientRect();
        if (b.width < 2 || b.height < 2) return true;
        const anyIn = rects.some(r => r.right > b.left && r.left < b.right && r.bottom > b.top && r.top < b.bottom);
        if (!anyIn) return true;
      }
    }
    return false;
  };
  const covered = (el, r) => {
    const x = r.left + r.width / 2, y = r.top + r.height / 2;
    if (x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) return false;
    const hit = document.elementFromPoint(x, y);
    if (!hit || hit === el || el.contains(hit) || hit.contains(el)) return false;
    if (['IMG', 'SVG', 'CANVAS', 'VIDEO'].includes(hit.tagName.toUpperCase())) return true;
    const c = rgba(getComputedStyle(hit).backgroundColor);
    return !!(c && c[3] > 0.9);
  };
  const reason = (node, el) => {
    const range = document.createRange(); range.selectNodeContents(node);
    const rects = Array.from(range.getClientRects()).filter(r => r.width > 0 && r.height > 0);
    if (!rects.length) return 'not displayed';
    const cs = getComputedStyle(el);
    if (cs.visibility !== 'visible') return 'visibility hidden';
    if (opacity(el) < 0.1) return 'transparent';
    if (parseFloat(cs.fontSize) < 4) return 'tiny text';
    const isSvg = el instanceof SVGElement;
    const color = rgba(isSvg ? cs.fill : cs.color) || rgba(cs.color);
    if (color && color[3] < 0.1) return 'transparent text';
    if (rects.every(r => r.right <= 0 || r.bottom <= 0 || r.left >= W || r.top >= H)) return 'off the page';
    if (rects.every(r => r.width < 2 || r.height < 2)) return 'tiny box';
    if (clippedAway(el, rects)) return 'clipped away';
    const bg = background(el);
    if (color && bg && contrast(color, bg) < 1.25) return 'same colour as the background';
    if (rects.every(r => covered(el, r))) return 'covered by another element';
    return null;
  };
  const hidden = {};
  const walker = document.createTreeWalker(document.body || root, NodeFilter.SHOW_TEXT);
  const nodes = []; let n; while ((n = walker.nextNode())) nodes.push(n);
  for (const node of nodes) {
    const clean = strip(node.nodeValue);
    if (clean !== node.nodeValue) node.nodeValue = clean;
    if (!clean.trim()) continue;
    const el = node.parentElement;
    if (!el || SKIP.has(el.tagName.toUpperCase())) continue;
    const why = reason(node, el);
    if (why) {
      const sr = (why === 'clipped away' || why === 'tiny box') && srOnly(el) && srLabel(clean);
      const ui = sr || (REVEALABLE.has(why) && inUi(el));
      node.nodeValue = (ui ? UOPEN : OPEN) + clean + (ui ? UCLOSE : CLOSE);
      const key = sr ? 'screen-reader label' : ui ? why + ' (menu or dialog)' : why;
      hidden[key] = (hidden[key] || 0) + 1;
    }
  }
  for (const e of document.querySelectorAll('[' + IMG + ']')) e.removeAttribute(IMG);
  const images = [];
  Array.from(document.images).forEach(img => {
    const r = img.getBoundingClientRect();
    if (r.width < 24 || r.height < 24 || !img.complete || !img.naturalWidth) return;
    const cs = getComputedStyle(img);
    if (cs.visibility !== 'visible' || opacity(img) < 0.1) return;
    img.setAttribute(IMG, String(images.length));
    images.push(img.currentSrc || img.src);
  });
  return {hidden, images, height: H};
}
"""


def _data_uri(src: str) -> bytes | None:
    head, _, data = src.partition(",")
    if not head.startswith("data:image/") or ";base64" not in head:
        return None
    try:
        raw = base64.b64decode(data, validate=False)
    except ValueError:
        return None
    return raw if len(raw) <= IMAGE_POLICY.max_bytes else None


def render(page: FetchedPage, fetch=safe_fetch) -> Rendered:
    """Open `page` (already fetched) in Chromium with page JS off and mark what's hidden.
    `fetch(url, policy)` loads the page's stylesheets and images (tests pass a fake)."""
    try:
        from playwright.sync_api import Error as PwError
        from playwright.sync_api import sync_playwright
    except ImportError as exc:   # pragma: no cover - a dependency
        raise BrowserUnavailable("the browser library (playwright) isn't installed") from exc
    loaded = {"stylesheets": 0, "images": 0, "refused": 0}
    image_bytes: dict[str, bytes] = {}
    img_attr = f"data-wv{secrets.token_hex(4)}"

    def handle(route):
        req = route.request
        url = req.url
        if req.is_navigation_request():
            if url.split("#")[0] == page.final_url.split("#")[0]:
                ctype = page.content_type + (f"; charset={page.charset}" if page.charset else "")
                return route.fulfill(status=200, body=page.body, headers={"content-type": ctype})
            loaded["refused"] += 1
            return route.abort()
        kind = req.resource_type
        if kind == "stylesheet" and loaded["stylesheets"] < MAX_STYLESHEETS:
            policy = STYLE_POLICY
        elif kind == "image" and loaded["images"] < MAX_IMAGES:
            policy = IMAGE_POLICY
        else:
            loaded["refused"] += 1
            return route.abort()
        if not url.startswith("https://"):
            loaded["refused"] += 1
            return route.abort()
        try:
            got = fetch(url, policy)               # its own site's rules: HTTPS, public address, caps
        except (FetchError, ValueError):
            loaded["refused"] += 1
            return route.abort()
        loaded["stylesheets" if kind == "stylesheet" else "images"] += 1
        if kind == "image":
            image_bytes[url] = got.body
        return route.fulfill(status=200, body=got.body, headers={"content-type": got.content_type})

    try:
        with sync_playwright() as pw:
            try:
                browser = launch(pw.chromium, PwError)
            except PwError as exc:
                text = str(exc)
                if "Executable doesn't exist" in text:
                    raise BrowserUnavailable("the browser for checking web pages isn't installed yet") from None
                raise BrowserUnavailable(
                    "the browser for checking web pages can't start; it may need system libraries: "
                    f"run `sudo {sys.executable} -m playwright install-deps chromium` once") from None
            try:
                ctx = browser.new_context(java_script_enabled=False, viewport={"width": WIDTH, "height": 1000},
                                          service_workers="block", accept_downloads=False,
                                          user_agent="Mozilla/5.0 (X11; Linux x86_64) Chrome")
                ctx.route("**/*", handle)
                tab = ctx.new_page()
                tab.goto(page.final_url, wait_until="load", timeout=NAV_TIMEOUT_MS)
                height = tab.evaluate("() => document.documentElement.scrollHeight")
                tab.set_viewport_size({"width": WIDTH, "height": max(1000, min(int(height or 0), MAX_HEIGHT))})
                result = tab.evaluate(_CHECK_JS, [HIDDEN_OPEN, HIDDEN_CLOSE, UI_OPEN, UI_CLOSE, img_attr])
                html = tab.content()
            finally:
                browser.close()
    except BrowserUnavailable:
        raise
    except PwError as exc:
        raise BrowserUnavailable(f"the browser check failed ({type(exc).__name__})") from None
    images: dict[int, bytes] = {}
    for i, src in enumerate(result.get("images") or []):
        data = _data_uri(src) if src.startswith("data:") else image_bytes.get(src)
        if data:
            images[i] = data
    return Rendered(html=html, img_attr=img_attr, images=images, hidden=dict(result.get("hidden") or {}),
                    loaded=loaded, truncated=int(result.get("height") or 0) > MAX_HEIGHT)


__all__ = ["BrowserUnavailable", "HIDDEN_CLOSE", "HIDDEN_OPEN", "UI_CLOSE", "UI_OPEN", "Rendered", "ensure_installed", "render"]
