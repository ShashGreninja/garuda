"""A checked web page -> the document message (tagged lines, core/doc_contract.py).

Copied from branch f0101_web_extract_and_detect_cpy_paste (ingest/html_clean.py: the
Markdown block builder, tables with colspan/rowspan, lists, definition lists, main region
first, repeated menus once; ingest/bundle.py: the data-link rule). Changed here:
  - what is hidden is decided by the browser check (browser.py), not guessed from inline
    styles and class names; hidden text arrives wrapped in marker characters;
  - hidden text is not deleted: the whole line becomes a `white_text` line (the document
    rule), so the injection classifier scores it and the report shows it. Hidden page
    furniture (a menu, navigation, dialog, closed <details>, something a button opens) and
    short hidden labels become `hidden_ui` lines: withheld and scored the same way, but not
    counted in the risk score (D48). A hidden line that only repeats a visible line (a mobile
    copy of the menu) is dropped instead;
  - a link whose target holds an address, ENS name or e-mail keeps the target next to its
    text (the branch measured the Q-LLM missing the payee without it). The target is not
    text a person sees, so that line is `unverified`. Links are never visited;
  - text read by OCR from the page's visible images follows the image as `ocr_only` lines;
  - no metadata (<meta>, JSON-LD, title/aria-label tooltips, SVG title/desc), no comments,
    no scripts, styles, frames or <noscript> (shown only with JavaScript off);
  - no synthetic "Other page text" heading: every line is text from the page.
"""
from __future__ import annotations

import re
from dataclasses import dataclass, field
from urllib.parse import urljoin

from bs4 import BeautifulSoup, CData, Comment, Declaration, Doctype, ProcessingInstruction

from ...core.doc_contract import MAX_LINE_CHARS, DocLine, DocMessage, LineOrigin, LineTag
from .browser import HIDDEN_CLOSE, HIDDEN_OPEN, UI_CLOSE, UI_OPEN, Rendered
from .normalize import NormReport, normalize_text

DROP_TAGS = ["script", "style", "template", "iframe", "frame", "frameset", "object", "embed", "applet",
             "canvas", "link", "base", "noscript", "head", "title"]
DATA_LINK = re.compile(r"0x[0-9a-fA-F]{8,}|\.eth\b|^mailto:", re.I)
LINK_MARK = "\ue002"                         # this line carries a link target (not visible text)
IMG_OPEN, IMG_CLOSE = "\ue003", "\ue004"     # where visible image k sits: k
_IMG_REF = re.compile(f"{IMG_OPEN}(\\d+){IMG_CLOSE}")
_MARKS = re.compile(f"[{HIDDEN_OPEN}{HIDDEN_CLOSE}{UI_OPEN}{UI_CLOSE}{LINK_MARK}]")
_COUNTED = re.compile(f"{HIDDEN_OPEN}([^{HIDDEN_CLOSE}]*){HIDDEN_CLOSE}?")
_UI = re.compile(f"{UI_OPEN}([^{UI_CLOSE}]*){UI_CLOSE}?")
SHORT_LABEL_WORDS = 4
_PAYMENT_HINT = re.compile(r"\d|\.eth\b|0x", re.I)
_WS = re.compile(r"\s+")
_HAS_WORD = re.compile(r"\w")
MAIN_SELECTORS = ["main", "[role=main]", "article", "#main", "#content", "#main-content", ".main-content"]
HEADINGS = {"h1": 1, "h2": 2, "h3": 3, "h4": 4, "h5": 5, "h6": 6}
SEPARATE_INLINE = {"a", "button"}
BLOCK_TAGS = {
    "address", "article", "aside", "blockquote", "caption", "dd", "details", "dialog", "div", "dl", "dt",
    "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header",
    "hr", "li", "main", "nav", "ol", "p", "pre", "section", "summary", "table", "tbody", "td", "tfoot",
    "th", "thead", "tr", "ul", "button", "label", "option", "select", "textarea",
}


@dataclass
class PageLines:
    msg: DocMessage
    title: str = ""
    norm: NormReport = field(default_factory=NormReport)
    dropped_duplicates: int = 0          # hidden lines that only repeated a visible line
    hidden_chars: int = 0


def _norm(s: str) -> str:
    return _WS.sub(" ", s).strip()


def _span(cell, attr: str) -> int:
    try:
        return max(1, min(int(cell.get(attr, 1)), 50))
    except (TypeError, ValueError):
        return 1


def _table_rows(table) -> list[list[str | None]]:
    """This table's own rows; a rowspan cell's text repeats in each row it covers, the extra
    slots of a colspan are None (from the source branch)."""
    grid: list[list[str | None]] = []
    pending: dict[int, tuple[int, str | None]] = {}
    for tr in (tr for tr in table.find_all("tr") if tr.find_parent("table") is table):
        row: list[str | None] = []
        col = 0

        def fill_rowspans():
            nonlocal col
            while pending.get(col, (0, None))[0] > 0:
                left, text = pending[col]
                pending[col] = (left - 1, text)
                row.append(text)
                col += 1

        for cell in tr.find_all(["th", "td"], recursive=False):
            fill_rowspans()
            text = _norm(cell.get_text(" ", strip=True))
            cs, rs = _span(cell, "colspan"), _span(cell, "rowspan")
            for k in range(cs):
                row.append(text if k == 0 else None)
                if rs > 1:
                    pending[col] = (rs - 1, text if k == 0 else None)
                col += 1
        fill_rowspans()
        if any(_MARKS.sub("", c or "").strip() for c in row):
            grid.append(row)
    return grid


def md_table(rows: list[list[str | None]]) -> str:
    """A Markdown table (first row = header), one line per row."""
    cells = [["" if c is None else _norm(c).replace("|", "\\|") for c in r] for r in rows]
    if not cells:
        return ""
    ncol = max(len(r) for r in cells)
    cells = [r + [""] * (ncol - len(r)) for r in cells]
    if not any(_MARKS.sub("", c) for c in cells[0]):
        cells[0] = [f"col {i + 1}" for i in range(ncol)]
    line = lambda r: "| " + " | ".join(r) + " |"  # noqa: E731
    return "\n".join([line(cells[0]), "| " + " | ".join(["---"] * ncol) + " |", *map(line, cells[1:])])


def _md_escape_start(line: str) -> str:
    """Text that merely looks like Markdown syntax at a line start must stay text."""
    return "\\" + line if re.match(r"(#{1,6}\s|[-*+]\s|\d+[.)]\s|>|```|\|)", _MARKS.sub("", line)) else line


def _md_list(lst, ordered: bool, img_attr: str, depth: int = 0) -> str:
    lines = []
    for i, li in enumerate(lst.find_all("li", recursive=False), start=1):
        sub: list[str] = []
        _md_blocks(li, sub, img_attr)
        bullet = f"{i}." if ordered else "-"
        indent = "  " * depth
        body = "\n".join(sub).split("\n")
        if not any(body):
            continue
        lines.append(f"{indent}{bullet} {body[0]}")
        lines += [f"{indent}  {ln}" for ln in body[1:] if ln]
    return "\n".join(lines)


def _md_dl(dl) -> str:
    lines, term = [], None
    for el in dl.find_all(["dt", "dd"]):
        if el.find_parent("dl") is not dl:
            continue
        t = _norm(el.get_text(" "))
        if el.name == "dt":
            if term:
                lines.append(f"- **{term}**")
            term = t
        elif term:
            lines.append(f"- **{term}:** {t}")
            term = None
        elif t:
            lines.append(f"  {t}")
    if term:
        lines.append(f"- **{term}**")
    return "\n".join(lines)


def _md_blocks(node, out: list[str], img_attr: str) -> None:
    """Markdown blocks for `node`'s children, in document order (from the source branch)."""
    buf: list[str] = []

    def flush():
        t = _norm("".join(buf))
        buf.clear()
        if t and (_HAS_WORD.search(_MARKS.sub("", _IMG_REF.sub("", t))) or _IMG_REF.search(t)):
            out.append(_md_escape_start(t))

    for child in node.children:
        name = getattr(child, "name", None)
        if name is None:
            buf.append(str(child))
        elif name in HEADINGS:
            flush()
            if t := _norm(child.get_text(" ")):
                out.append("#" * HEADINGS[name] + " " + t)
        elif name == "table":
            flush()
            if rows := _table_rows(child):
                out.append(md_table(rows))
            if cap := child.find("caption"):
                if c := _norm(cap.get_text(" ")):
                    out.append(f"*Table: {c}*")
        elif name in ("ul", "ol"):
            flush()
            if items := _md_list(child, name == "ol", img_attr):
                out.append(items)
        elif name == "dl":
            flush()
            if items := _md_dl(child):
                out.append(items)
        elif name == "pre":
            flush()
            code = "\n".join(ln.rstrip() for ln in child.get_text("").split("\n")).strip("\n")
            if code.strip():
                out.append(code)
        elif name in ("hr", "br"):
            flush()
        elif name in ("img", "input", "source"):
            alt = _norm(child.get("alt", "")) if name != "input" else ""
            ref = child.get(img_attr)
            if alt:
                buf.append(f" [image: {alt}] ")
            if ref is not None and ref.isdigit():
                buf.append(f"{IMG_OPEN}{ref}{IMG_CLOSE}")
        elif name in BLOCK_TAGS or child.find(list(BLOCK_TAGS) + list(HEADINGS)):
            flush()
            _md_blocks(child, out, img_attr)
        else:
            if name in SEPARATE_INLINE and buf and buf[-1] and not buf[-1][-1].isspace():
                buf.append(" ")
            # images inside inline elements (a > img) keep their place too
            for img in child.find_all("img") if hasattr(child, "find_all") else ():
                ref = img.get(img_attr)
                if ref is not None and ref.isdigit():
                    img.insert_after(f"{IMG_OPEN}{ref}{IMG_CLOSE}")
            buf.append(child.get_text(""))
    flush()


def _main_region(root):
    for sel in MAIN_SELECTORS:
        found = root.select(sel)
        if len(found) == 1 and len(_norm(_MARKS.sub("", found[0].get_text(" ")))) >= 200:
            return found[0]
    return None


def _dedupe(blocks: list[str]) -> list[str]:
    seen, out = set(), []
    for b in blocks:
        if b not in seen:
            seen.add(b)
            out.append(b)
    return out


def _clean_tree(soup, base_url: str) -> None:
    for node in soup.find_all(string=lambda s: isinstance(s, (Comment, CData, ProcessingInstruction, Declaration,
                                                            Doctype))):
        node.extract()
    for tag in soup.find_all(DROP_TAGS):
        if not tag.decomposed:
            tag.decompose()
    for t in soup.select("svg title, svg desc"):
        t.decompose()
    for a in soup.find_all("a", href=True):
        href = a["href"].strip()
        if not href or href.startswith(("#", "javascript:")):
            continue
        full = urljoin(base_url, href)
        if DATA_LINK.search(full):
            a.append(f" {LINK_MARK}<{full}>")


def short_label(text: str) -> bool:
    """A few words of interface text that can't carry a payment: 4 words or fewer, no digits,
    no address or ENS name ("Auto", "Dark", "Explore apps", "Skip to main content")."""
    t = _norm(text)
    return bool(t) and len(t.split()) <= SHORT_LABEL_WORDS and not _PAYMENT_HINT.search(t)


def _hidden_tag(line: str) -> LineTag | None:
    """white_text when the line holds hidden text that counts; hidden_ui when its only hidden
    text is page furniture (menus, dialogs) or one short label; None when nothing is hidden (D48).
    The short-label test is on all of the line's counted hidden text together, so splitting a
    hidden sentence into many small elements doesn't make it a label."""
    counted = " ".join(_COUNTED.findall(line))
    if counted.strip() and not short_label(counted):
        return LineTag.WHITE_TEXT
    if counted.strip() or any(seg.strip() for seg in _UI.findall(line)):
        return LineTag.HIDDEN_UI
    if any(m in line for m in (HIDDEN_OPEN, HIDDEN_CLOSE, UI_OPEN, UI_CLOSE)):
        return LineTag.HIDDEN_UI       # a marker around whitespace only
    return None


def page_lines(rendered: Rendered, base_url: str, name: str, ocr=None) -> PageLines:
    """The marked DOM -> tagged, numbered, normalised lines. `ocr(bytes) -> str` reads images."""
    soup = BeautifulSoup(rendered.html, "lxml")
    title = _norm(soup.title.get_text(" ")) if soup.title else ""
    _clean_tree(soup, base_url)
    root = soup.body or soup
    main = _main_region(root)
    blocks: list[str] = []
    if main is not None:
        _md_blocks(main, blocks, rendered.img_attr)
        main.extract()
        rest: list[str] = []
        _md_blocks(root, rest, rendered.img_attr)
        blocks += _dedupe(rest)
    else:
        _md_blocks(root, blocks, rendered.img_attr)

    raw_lines: list[tuple[str, LineTag, LineOrigin]] = []
    for block in blocks:
        for ln in block.split("\n"):
            refs = [int(k) for k in _IMG_REF.findall(ln)]
            ln = _IMG_REF.sub("", ln)
            if ln.strip():
                tag = _hidden_tag(ln)
                if tag is not None:
                    pass
                elif LINK_MARK in ln:
                    tag = LineTag.UNVERIFIED
                else:
                    tag = LineTag.VERIFIED
                raw_lines.append((ln, tag, LineOrigin.TEXT))
            for k in refs:
                text = ocr(rendered.images[k]) if ocr and k in rendered.images else ""
                for o in (text or "").splitlines():
                    if o.strip():
                        raw_lines.append((o, LineTag.OCR_ONLY, LineOrigin.IMAGE))

    out = PageLines(msg=None, title=title)  # type: ignore[arg-type]
    cleaned: list[tuple[str, LineTag, LineOrigin]] = []
    for ln, tag, origin in raw_lines:
        if tag in (LineTag.WHITE_TEXT, LineTag.HIDDEN_UI):
            out.hidden_chars += sum(len(m) for m in _COUNTED.findall(ln) + _UI.findall(ln))
        text = normalize_text(_MARKS.sub("", ln), out.norm)
        text = _norm(text)
        if text:
            cleaned.append((text, tag, origin))
    visible = {t for t, tag, _ in cleaned if tag not in (LineTag.WHITE_TEXT, LineTag.HIDDEN_UI)}
    lines: list[DocLine] = []
    for text, tag, origin in cleaned:
        if tag in (LineTag.WHITE_TEXT, LineTag.HIDDEN_UI) and text in visible:
            out.dropped_duplicates += 1
            continue
        for start in range(0, len(text), MAX_LINE_CHARS):
            part = text[start:start + MAX_LINE_CHARS].strip()
            if part:
                lines.append(DocLine(tag=tag, content=part, line=len(lines) + 1, page=1, origin=origin))
    unverified = any(ln.tag in (LineTag.UNVERIFIED, LineTag.OCR_ONLY) for ln in lines)
    out.msg = DocMessage(file=name, lines=lines, pages=1,
                         delta=float(out.hidden_chars) + (0.1 if unverified else 0.0))
    return out


__all__ = ["PageLines", "md_table", "page_lines"]
