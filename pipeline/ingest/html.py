"""HTML -> visible lines, with hidden content reported (stdlib only).

Removed and reported: <script>/<style>/<template>/<noscript>/<head> content, comments,
elements with `hidden`, `aria-hidden="true"`, inline styles that hide text
(display:none, visibility:hidden, opacity:0, font-size:0, off-screen positioning,
zero size, transparent or white-on-white colour) and common hiding classes.

Best effort only: CSS in stylesheets is not evaluated (no browser). The branch
f0101_web_extract_and_detect_cpy_paste adds a headless-Chrome render diff for that;
it can be plugged in later. Hidden text is never given to the Q-LLM either way, and
any hidden text that carries an address/amount or an instruction blocks the document.
"""
from __future__ import annotations

import re
from html.parser import HTMLParser

_SKIP_TAGS = {"script", "style", "template", "noscript", "head", "svg", "iframe", "object", "embed"}
_VOID = {"br", "img", "hr", "input", "meta", "link", "area", "base", "col", "source", "track", "wbr"}
_BLOCK = {"p", "div", "li", "tr", "h1", "h2", "h3", "h4", "h5", "h6", "section", "article", "table", "ul", "ol",
          "header", "footer", "main", "blockquote", "pre", "dd", "dt", "form", "nav"}
_HIDE_STYLE = re.compile(
    r"(?i)(display\s*:\s*none|visibility\s*:\s*(hidden|collapse)|opacity\s*:\s*0(\.0+)?\s*(;|$)|font-size\s*:\s*0|"
    r"(left|top|right|text-indent)\s*:\s*-\d{3,}|(width|height)\s*:\s*0(px)?\s*(;|$)|clip\s*:\s*rect\(0|"
    r"color\s*:\s*(transparent|#fff\b|#ffffff\b|white\b|rgba\([^)]*,\s*0\s*\)))")
_HIDE_CLASS = re.compile(r"(?i)\b(hidden|d-none|sr-only|visually-hidden|invisible|screen-reader-text|hide)\b")


class _Parser(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.stack: list[tuple[str, bool]] = []   # (tag, hidden)
        self.lines: list[str] = []
        self.cur: list[str] = []
        self.row: list[str] | None = None
        self.cell: list[str] | None = None
        self.hidden: list[tuple[str, str]] = []   # (text, reason)
        self.hidden_buf: list[str] = []
        self.hidden_reason = ""

    def _is_hidden(self) -> bool:
        return any(h for _, h in self.stack)

    def handle_starttag(self, tag, attrs):
        a = {k.lower(): (v or "") for k, v in attrs}
        reason = ""
        if tag in _SKIP_TAGS:
            reason = f"<{tag}> content"
        elif "hidden" in a:
            reason = "hidden attribute"
        elif a.get("aria-hidden", "").lower() == "true":
            reason = "aria-hidden"
        elif _HIDE_STYLE.search(a.get("style", "")):
            reason = f"inline style ({_HIDE_STYLE.search(a['style']).group(0)})"
        elif _HIDE_CLASS.search(a.get("class", "")):
            reason = f"hiding class ({_HIDE_CLASS.search(a['class']).group(0)})"
        if tag in _VOID:
            if tag == "br":
                self._flush()
            if tag == "img" and a.get("alt") and not reason and not self._is_hidden():
                self.cur.append(f" [image: {a['alt']}] ")
            return
        if reason and not self._is_hidden():
            self.hidden_reason = reason
            self.hidden_buf = []
        self.stack.append((tag, bool(reason)))
        if self._is_hidden():
            return
        if tag == "tr":
            self._flush()
            self.row = []
        elif tag in ("td", "th"):
            self.cell = []
        elif tag in _BLOCK:
            self._flush()

    def handle_endtag(self, tag):
        if tag in _VOID:
            return
        # pop to the matching tag (tolerate sloppy HTML)
        for i in range(len(self.stack) - 1, -1, -1):
            if self.stack[i][0] == tag:
                was_hidden_root = self.stack[i][1] and not any(h for _, h in self.stack[:i])
                del self.stack[i:]
                if was_hidden_root:
                    text = re.sub(r"\s+", " ", " ".join(self.hidden_buf)).strip()
                    boring = tag in ("style", "script", "head", "svg")
                    if text and (not boring or re.search(r"0x[0-9a-fA-F]{40}", text)):
                        self.hidden.append((text, self.hidden_reason))
                    self.hidden_buf = []
                break
        if self._is_hidden():
            return
        if tag in ("td", "th") and self.cell is not None and self.row is not None:
            self.row.append(re.sub(r"\s+", " ", "".join(self.cell)).strip())
            self.cell = None
        elif tag == "tr" and self.row is not None:
            if any(self.row):
                self.lines.append(" | ".join(self.row))
            self.row = None
        elif tag in _BLOCK:
            self._flush()

    def handle_data(self, data):
        if self._is_hidden():
            self.hidden_buf.append(data)
            return
        if self.cell is not None:
            self.cell.append(data)
        else:
            self.cur.append(data)

    def handle_comment(self, data):
        if data.strip():
            self.hidden.append((re.sub(r"\s+", " ", data).strip(), "HTML comment"))

    def _flush(self):
        text = re.sub(r"\s+", " ", "".join(self.cur)).strip()
        if text:
            self.lines.append(text)
        self.cur = []


def html_to_lines(html: str) -> tuple[list[str], list[tuple[str, str]]]:
    p = _Parser()
    p.feed(html)
    p.close()
    p._flush()
    return p.lines, p.hidden
