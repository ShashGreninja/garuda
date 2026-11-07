"""Turn untrusted HTML into everything a reader can see, as text and Markdown.

* visible text and tables      -> kept, also rendered as Markdown in reading order
* images (alt/title + OCR)      -> kept
* metadata (meta tags, JSON-LD, link targets, title/aria-label attributes)
                                -> kept, labelled "not shown to the reader"
* <script>, <style>, comments, hidden / aria-hidden / display:none elements, noscript
                                -> removed (only counted)

Hiding is detected best-effort. Without a browser we cannot evaluate
stylesheets, so text hidden via a CSS class rule in a <style> block, or coloured
to match the background, ends up as visible text. Later stages must not depend
on this being perfect.
"""
from __future__ import annotations

import json
import re
from collections import Counter
from urllib.parse import urljoin, urlsplit

from bs4 import BeautifulSoup, CData, Comment, Declaration, Doctype, ProcessingInstruction

from .bundle import DATA_LINK, Extraction, ImageItem, MetaItem, Table, md_table

# Never rendered as text and never data. Their contents are discarded outright.
DROP_TAGS = ["script", "style", "template", "iframe", "frame", "frameset",
             "object", "embed", "applet", "canvas", "link", "base"]
# Rendered only when JavaScript is off; treated as hidden.
HIDDEN_TAGS = ["noscript"]

HIDDEN_STYLE = re.compile(
    r"display\s*:\s*none"
    r"|visibility\s*:\s*(hidden|collapse)"
    r"|opacity\s*:\s*0*(\.0+)?\s*(;|!|$)"
    r"|font-size\s*:\s*0+(\.0+)?\s*(px|pt|em|rem|%)?\s*(;|!|$)"
    r"|(left|top|text-indent)\s*:\s*-\d{3,}",  # pushed off-screen
    re.I,
)
# Common framework utility classes that hide content (Bootstrap, Tailwind, ...).
HIDDEN_CLASSES = {"hidden", "d-none", "invisible", "sr-only", "visually-hidden", "hide"}
CSS_URL = re.compile(r"url\(\s*['\"]?([^'\")]+)['\"]?\s*\)", re.I)
_WS = re.compile(r"\s+")
MAX_META_VALUE = 5000


def _norm(s: str) -> str:
    return _WS.sub(" ", s).strip()


def is_hidden(tag) -> bool:
    if tag.has_attr("hidden"):
        return True
    if str(tag.get("aria-hidden", "")).strip().lower() == "true":
        return True
    if tag.name == "input" and str(tag.get("type", "")).lower() == "hidden":
        return True
    if HIDDEN_STYLE.search(str(tag.get("style", ""))):
        return True
    classes = tag.get("class") or []
    return bool(HIDDEN_CLASSES.intersection(c.lower() for c in classes))


def _span(cell, attr: str) -> int:
    try:
        return max(1, min(int(cell.get(attr, 1)), 50))
    except (TypeError, ValueError):
        return 1


def _table_rows(table) -> list[list[str | None]]:
    """Raw grid of this table's own rows (not nested tables').

    colspan/rowspan are laid out so columns stay aligned. A rowspan cell's text
    is repeated in each row it covers (it applies to each of them: "Analyst" for
    both people); the extra slots of a colspan are None.
    """
    grid: list[list[str | None]] = []
    pending: dict[int, tuple[int, str | None]] = {}  # column -> (rows still covered, text) by a rowspan above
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
        if any(row):
            grid.append(row)
    return grid


def _img_src(tag) -> str:
    """The URL a browser would actually load, including common lazy-load attributes."""
    for attr in ("src", "data-src", "data-lazy-src", "data-original"):
        v = (tag.get(attr) or "").strip()
        if v and not v.startswith("data:image/gif;base64,R0lGOD"):  # 1x1 lazy-load placeholder
            return v
    srcset = (tag.get("srcset") or tag.get("data-srcset") or "").strip()
    return srcset.split(",")[0].split()[0] if srcset else ""


def _collect_metadata(soup) -> list[MetaItem]:
    meta: list[MetaItem] = []
    for m in soup.find_all("meta"):
        key = m.get("name") or m.get("property") or m.get("itemprop") or m.get("http-equiv")
        content = _norm(m.get("content") or "")
        if key and content:
            meta.append(MetaItem(f"meta[{key}]", content[:MAX_META_VALUE]))
    for i, s in enumerate(soup.find_all("script", attrs={"type": re.compile(r"ld\+json", re.I)}), start=1):
        raw = s.string or s.get_text()
        try:
            value = json.dumps(json.loads(raw), ensure_ascii=False, separators=(",", ":"))
        except (ValueError, TypeError):
            value = _norm(raw)
        if value:
            meta.append(MetaItem(f"json-ld {i}", value[:MAX_META_VALUE]))
    return meta


def clean_html(html: str, source: str = "html", kind: str = "html", base_url: str | None = None) -> Extraction:
    soup = BeautifulSoup(html, "lxml")
    title_tag = soup.head.title if soup.head and soup.head.title else soup.title
    title = _norm(title_tag.get_text(" ")) if title_tag else ""
    removed: Counter[str] = Counter()
    metadata = _collect_metadata(soup)  # before <head>/<script> are dropped

    for node in soup.find_all(string=lambda s: isinstance(s, (Comment, CData, ProcessingInstruction, Declaration, Doctype))):
        if isinstance(node, Doctype):
            removed["doctype"] += 1
        else:
            removed["comment"] += 1
        node.extract()

    if soup.head:
        soup.head.decompose()
    for tag in soup.find_all(DROP_TAGS):
        if not tag.decomposed:  # may already be gone with a dropped parent
            removed[tag.name] += 1
            tag.decompose()

    for tag in soup.find_all(True):
        if tag.decomposed:
            continue
        reason = tag.name if tag.name in HIDDEN_TAGS else ("hidden element" if is_hidden(tag) else None)
        if reason:
            removed[reason] += 1
            tag.decompose()

    # SVG: <title>/<desc> are tooltips (metadata); <text> is drawn on screen and stays visible.
    for t in soup.select("svg title, svg desc"):
        if text := _norm(t.get_text(" ")):
            metadata.append(MetaItem(f"svg <{t.name}>", text))
        t.decompose()

    # Images (only those still in the visible tree).
    images: list[ImageItem] = []
    seen_urls: set[str] = set()

    def add_image(url: str, alt: str = "", ttl: str = "", what: str = "img"):
        url = url.strip()
        if not url:
            return
        resolved = url if url.startswith("data:") or base_url is None else urljoin(base_url, url)
        if resolved in seen_urls:
            return
        seen_urls.add(resolved)
        images.append(ImageItem(f"{source} {what} {len(images) + 1}", resolved, _norm(alt), _norm(ttl)))

    for tag in soup.find_all(["img", "source", "input"]):
        if tag.name == "input" and str(tag.get("type", "")).lower() != "image":
            continue
        add_image(_img_src(tag), tag.get("alt", ""), tag.get("title", ""), tag.name)
    for tag in soup.find_all(style=CSS_URL):
        for url in CSS_URL.findall(tag["style"]):
            add_image(url, what="css-background")

    # Link targets and tooltip-style attributes are invisible but often carry data
    # (e.g. a name linking to an explorer page that contains the wallet address).
    seen_links: set[str] = set()
    for a in soup.find_all("a", href=True):
        href = a["href"].strip()
        if not href or href.startswith(("#", "javascript:")):
            continue
        full = href if base_url is None else urljoin(base_url, href)
        if full not in seen_links:
            seen_links.add(full)
            metadata.append(MetaItem(f"link \"{_norm(a.get_text(' '))[:80]}\"", full))
        if DATA_LINK.search(full):
            # Keep the data next to its context: "Rahul ... wallet: view on Etherscan <https://...0xdbF0...>".
            # Measured: with the target only in the metadata section, the Q-LLM missed the recipient.
            a.append(f" <{full}>")
    for tag in soup.find_all(attrs={"title": True}):
        if tag.name not in ("img", "source") and (v := _norm(tag["title"])):
            metadata.append(MetaItem(f"<{tag.name} title>", v))
    for tag in soup.find_all(attrs={"aria-label": True}):
        if v := _norm(tag["aria-label"]):
            metadata.append(MetaItem(f"<{tag.name} aria-label>", v))

    tables = []
    for i, table in enumerate(soup.find_all("table"), start=1):
        if rows := _table_rows(table):
            tables.append(Table(f"{source} table {i}", rows, "html"))

    root = soup.body or soup
    main = _main_region(root)
    blocks: list[str] = []
    if main is not None:
        _md_blocks(main, blocks)
        main.extract()  # render the rest separately, then put main back for the plain-text pass
        rest: list[str] = []
        _md_blocks(root, rest)
        rest = _dedupe_menus(rest)
        if rest:
            blocks += ["---", "# Other page text (navigation, header, footer, sidebars)"] + rest
        root.append(main)
    else:
        _md_blocks(root, blocks)
    body_md = "\n\n".join(blocks)
    text = _visible_lines(soup)  # mutates the tree, so it runs last
    return Extraction(kind=kind, source=source, title=title, text=text, body_md=body_md, tables=tables,
                      images=images, metadata=metadata, removed=dict(removed))


MAIN_SELECTORS = ["main", "[role=main]", "article", "#main", "#content", "#main-content", ".main-content"]
_HAS_WORD = re.compile(r"\w")


def _main_region(root):
    """The page's main content element, if it marks one and it holds real text."""
    for sel in MAIN_SELECTORS:
        found = root.select(sel)
        if len(found) == 1 and len(_norm(found[0].get_text(" "))) >= 200:
            return found[0]
    return None


def _dedupe_menus(blocks: list[str]) -> list[str]:
    """Navigation repeats itself (desktop + mobile menus): keep the first copy of each block."""
    seen, out = set(), []
    for b in blocks:
        if b not in seen:
            seen.add(b)
            out.append(b)
    return out


HEADINGS = {"h1": 1, "h2": 2, "h3": 3, "h4": 4, "h5": 5, "h6": 6}


def _md_escape_start(line: str) -> str:
    """Text that merely looks like Markdown syntax at a line start must stay text."""
    return "\\" + line if re.match(r"(#{1,6}\s|[-*+]\s|\d+[.)]\s|>|```|\|)", line) else line


def _md_blocks(node, out: list[str]) -> None:
    """Append Markdown blocks for ``node``'s children, in document order.

    Headings -> ``#``, lists -> ``-``/``1.``, tables -> Markdown tables, ``<pre>`` ->
    fenced code, everything else -> paragraphs. Inline formatting is dropped
    (links that carry an address keep their target, see clean_html).
    """
    buf: list[str] = []

    def flush():
        t = _norm("".join(buf))
        buf.clear()
        if t and _HAS_WORD.search(t):  # lone "×", "☰", "❯" buttons carry nothing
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
            if items := _md_list(child, ordered=name == "ol"):
                out.append(items)
        elif name == "dl":
            flush()
            if items := _md_dl(child):
                out.append(items)
        elif name == "pre":
            flush()
            code = "\n".join(ln.rstrip() for ln in child.get_text("").split("\n")).strip("\n")
            if code.strip():
                fence = "````" if "```" in code else "```"
                out.append(f"{fence}\n{code}\n{fence}")
        elif name == "hr":
            flush()
            out.append("---")
        elif name == "br":
            flush()
        elif name in ("img", "input", "source"):
            if alt := _norm(child.get("alt", "")):
                buf.append(f" [image: {alt}] ")
        elif name in BLOCK_TAGS or child.find(list(BLOCK_TAGS) + list(HEADINGS)):
            flush()
            _md_blocks(child, out)
        else:
            if name in SEPARATE_INLINE and buf and buf[-1] and not buf[-1][-1].isspace():
                buf.append(" ")  # adjacent links/buttons are visually separate words
            buf.append(child.get_text(""))
    flush()


SEPARATE_INLINE = {"a", "button"}


def _md_dl(dl) -> str:
    """Definition list -> "- **term:** definition" lines."""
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


def _md_list(lst, ordered: bool, depth: int = 0) -> str:
    lines = []
    for i, li in enumerate(lst.find_all("li", recursive=False), start=1):
        sub: list[str] = []
        _md_blocks(li, sub)
        bullet = f"{i}." if ordered else "-"
        indent = "  " * depth
        body = "\n".join(sub).split("\n")
        if not any(body):
            continue
        lines.append(f"{indent}{bullet} {body[0]}")
        lines += [f"{indent}  {ln}" if ln else "" for ln in body[1:]]
    return "\n".join(lines)


BLOCK_TAGS = {
    "address", "article", "aside", "blockquote", "caption", "dd", "details", "dialog", "div", "dl", "dt",
    "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header",
    "hr", "li", "main", "nav", "ol", "p", "pre", "section", "summary", "table", "tbody", "td", "tfoot",
    "th", "thead", "tr", "ul", "button", "label", "option", "select", "textarea",
}


def _visible_lines(soup) -> str:
    """Text split the way a browser lays it out: one line per block (paragraph, cell, list item).

    Source-code line breaks inside a paragraph are just spaces to a browser, so they
    must not split a sentence in two.
    """
    for s in soup.find_all(string=True):
        if not s.find_parent("pre"):
            s.replace_with(_WS.sub(" ", str(s)))
    for br in soup.find_all("br"):
        br.replace_with("\n")
    for tag in soup.find_all(list(SEPARATE_INLINE)):
        tag.insert_after(" ")  # adjacent links/buttons are separate words on screen
    for tag in soup.find_all(BLOCK_TAGS):
        tag.insert_before("\n")
        tag.insert_after("\n")
    lines = (ln.strip() for ln in soup.get_text("").split("\n"))
    return "\n".join(ln for ln in lines if ln)


def page_host(url: str) -> str:
    return (urlsplit(url).hostname or "").lower()
