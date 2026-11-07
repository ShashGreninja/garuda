"""The single output format of the ingest stage: everything extracted, as Markdown.

Whatever the input (PDF, web page, HTML file, CSV, image, pasted text), the
result is an ``Extraction``. It holds every table, all visible text, text read
from images (OCR), and page metadata, each piece tagged with where it came from.

``to_markdown()`` renders it as the readable .md file that becomes the Q-LLM's
input. Content a human cannot see (scripts, comments, hidden elements) has
already been removed by the parsers and is only counted in ``removed``.
"""
from __future__ import annotations

import re
from dataclasses import asdict, dataclass, field
from urllib.parse import urlsplit

# A link carries payment-relevant data if its target has an address, ENS name or e-mail in it.
DATA_LINK = re.compile(r"0x[0-9a-fA-F]{8,}|\.eth\b|^mailto:", re.I)


@dataclass
class Table:
    source: str  # provenance, e.g. "employees.pdf p1 table 2"
    rows: list[list[str | None]]  # raw cells; None = empty slot of a merged cell
    method: str  # how it was found, e.g. "pdfplumber/lines", "html", "ocr"

    def to_markdown(self) -> str:
        return md_table(self.rows)


@dataclass
class ImageItem:
    source: str  # e.g. "https://site/page img 3"
    url: str  # resolved URL, "data:" URI prefix, or local path
    alt: str = ""
    title: str = ""
    status: str = ""  # "ocr", "no text found", "not fetched: ...", "error: ..."
    ocr_text: str = ""
    ocr_rows: list[list[str]] = field(default_factory=list)  # OCR'd lines split into cells
    address_checks: list[dict] = field(default_factory=list)  # EIP-55 status of addresses read by OCR


@dataclass
class MetaItem:
    source: str  # e.g. "meta[property=og:description]", "json-ld 1", "link 4"
    value: str


@dataclass
class HiddenFinding:
    location: str  # e.g. "p2 at (72,100)", "document", "text line 14"
    kind: str  # "hidden text", "hidden layer", "embedded file", "not visible when rendered", ...
    action: str  # "removed" (kept out of the output) | "reported" (only listed)
    reason: str
    excerpt: str = ""  # the hidden text itself: in to_dict() for auditing, never in to_markdown()


@dataclass
class Extraction:
    kind: str  # "pdf" | "web" | "html" | "csv" | "image" | "paste"
    source: str  # file name, final URL, or paste handle
    title: str = ""
    text: str = ""  # all visible text, plain, in reading order
    body_md: str = ""  # the same content as Markdown, tables inline where they appear
    tables: list[Table] = field(default_factory=list)
    images: list[ImageItem] = field(default_factory=list)
    metadata: list[MetaItem] = field(default_factory=list)  # present in the page but not shown as body text
    removed: dict[str, int] = field(default_factory=dict)  # counts of stripped content, by type
    address_checks: list[dict] = field(default_factory=list)  # for OCR'd inputs: EIP-55 status per address
    notes: list[str] = field(default_factory=list)
    hidden_findings: list[HiddenFinding] = field(default_factory=list)  # content a human cannot see
    visibility: dict = field(default_factory=dict)  # render-and-OCR diff report
    normalization: dict = field(default_factory=dict)  # what Unicode normalisation removed / flagged

    def to_dict(self) -> dict:
        return asdict(self)

    def to_markdown(self, include_site_links: bool = False, include_metadata: bool = False) -> str:
        """The Q-LLM's input: only the extracted content, nothing about how it was checked.

        Contains the visible content and text read from images. Page metadata
        (<meta>, JSON-LD, link targets, title/aria-label attributes, PDF
        annotations) is left out unless ``include_metadata``; it is listed in
        ``to_report()``. Never contains hidden text, or our own analysis of the
        content (removed items, address warnings, render check, normalisation,
        notes): that is in ``to_report()`` too.

        Left out but kept in ``to_dict()``: same-site navigation links (unless they
        contain an address/ENS/e-mail) and metadata already in the visible text.
        """
        out = [f"# {_inline(self.title) or self.source}", "", f"Source: {self.source}"]
        body = self.body_md or self._fallback_body()
        if body:
            out += ["", "## Content", "", demote_headings(body, 2)]

        imgs = [im for im in self.images if im.ocr_text or im.alt or im.title]
        if imgs:
            out += ["", "## Images"]
            for im in imgs:
                out += ["", f"### {im.source}"]
                if im.alt:
                    out.append(f"- **Alt text:** {_inline(im.alt)}")
                if im.title:
                    out.append(f"- **Title:** {_inline(im.title)}")
                if im.ocr_text:
                    out += ["", _ocr_block(im.ocr_text, im.ocr_rows)]

        if include_metadata:
            meta_lines, _ = self._metadata_lines(include_site_links)
            if meta_lines:
                out += ["", "## Metadata", ""] + meta_lines
        return "\n".join(out).rstrip() + "\n"

    def to_report(self) -> str:
        """For the user / auditor, never for a model: everything we concluded about the input,
        including the text of hidden content."""
        out = [f"# Ingest report: {_inline(self.title) or self.source}", "",
               f"- **Source:** {self.source}", f"- **Type:** {self.kind}"]
        if self.removed:
            out.append("- **Removed by the HTML parser (not visible):** "
                       + ", ".join(f"{k} ×{v}" for k, v in sorted(self.removed.items())))
        ocr_tables = [t.source for t in self.tables if t.method == "ocr"]
        if ocr_tables or any(im.ocr_text for im in self.images):
            out.append("- **Read by OCR (may contain misread characters):** "
                       + ", ".join(ocr_tables + [im.source for im in self.images if im.ocr_text]))
        if checks := self.all_address_checks():
            out += ["", "## Address checks (EIP-55)", ""]
            out += [f"- `{c['address']}`: {c['checksum']}" + (f" (OCR read `{c['ocr_raw']}`)" if c.get("ocr_raw") else "")
                    for c in checks]
        if self.hidden_findings:
            removed = [f for f in self.hidden_findings if f.action == "removed"]
            out += ["", "## Hidden content", "",
                    f"{len(removed)} item(s) removed from the Q-LLM input; "
                    f"{len(self.hidden_findings) - len(removed)} reported only.", ""]
            for f in self.hidden_findings:
                out.append(f"- **{f.kind}** ({f.action}) at {f.location}: {_inline(f.reason)}")
                if f.excerpt:
                    out.append(f"  - text: `{_inline(f.excerpt)[:200].replace('`', '´')}`")
        v = self.visibility
        if v:
            out += ["", "## Render-and-OCR check", ""]
            if v.get("status") != "ok":
                out.append(f"- not run: {v.get('status')}")
            else:
                why = ("hidden line(s) carry an address or amount"
                       if any(x.get("payment_data") for x in v.get("suspicious_lines", [])) else "large mismatch")
                out += [f"- **Method:** {v.get('method')}",
                        f"- **Text-layer words not visible when rendered:** "
                        f"{v.get('words_unseen')}/{v.get('words_in_text')} ({v.get('ratio', 0):.0%})",
                        f"- **Attack signal:** {'YES: ' + why if v.get('signal') else 'no'}"]
                if v.get("note"):
                    out.append(f"- **Note:** {v['note']}")
        nr = self.normalization
        if nr and (nr.get("removed") or nr.get("homoglyphs") or nr.get("changed_by_nfkc")):
            out += ["", "## Text normalisation", ""]
            if nr.get("removed"):
                out.append("- **Removed characters:** " + ", ".join(f"{k} ×{v}" for k, v in nr["removed"].items()))
            if nr.get("changed_by_nfkc"):
                out.append(f"- **Strings changed by NFKC:** {nr['changed_by_nfkc']}")
            for h in nr.get("homoglyphs", [])[:20]:
                chars = ", ".join(f"{c['char']} {c['codepoint']} {c['alias']}" for c in h["lookalikes"])
                out.append(f"- **Possible homoglyph spoofing:** `{h['word']}` ({chars})")
        meta_lines, _ = self._metadata_lines(include_site_links=True)
        if meta_lines:
            out += ["", "## Page metadata (not given to the Q-LLM)", ""] + meta_lines
        skipped = [im for im in self.images if im.status and im.status != "ocr"]
        if skipped:
            out += ["", "## Images not read", ""] + [f"- {im.source}: {im.status}" for im in skipped]
        if self.notes:
            out += ["", "## Notes", ""] + [f"- {n}" for n in self.notes]
        return "\n".join(out).rstrip() + "\n"

    def drop_lines(self, lines: list[str]) -> int:
        """Remove lines found to be invisible from everything the Q-LLM gets. Returns lines removed."""
        targets = {_inline(x) for x in lines if _inline(x)}
        if not targets:
            return 0
        n = 0

        def keep(ln: str) -> bool:
            nonlocal n
            if _inline(ln) in targets:
                n += 1
                return False
            return True

        self.text = "\n".join(ln for ln in self.text.split("\n") if keep(ln))
        self.body_md = re.sub(r"\n{3,}", "\n\n", "\n".join(
            ln for ln in self.body_md.split("\n") if _inline(ln) not in targets))
        for t in self.tables:
            t.rows = [[None if c is not None and _inline(c) in targets else c for c in r] for r in t.rows]
            t.rows = [r for r in t.rows if any(r)]
        if self.body_md:  # also blank matching cells inside Markdown tables
            for x in targets:
                self.body_md = self.body_md.replace(f"| {x} ", "|  ")
        return n

    def all_address_checks(self) -> list[dict]:
        return self.address_checks + [c for im in self.images for c in im.address_checks]

    def _fallback_body(self) -> str:
        parts = [t.to_markdown() for t in self.tables]
        if self.text:
            parts.append(self.text)
        return "\n\n".join(parts)

    def _metadata_lines(self, include_site_links: bool) -> tuple[list[str], int]:
        host = (urlsplit(self.source).hostname or "").lower() if self.kind == "web" else None
        lines, nav_skipped, seen = [], 0, set()
        haystack = self.text + self.body_md
        for m in self.metadata:
            if m.value in seen:
                continue
            seen.add(m.value)
            if m.source.startswith("link "):
                if m.value in haystack:
                    continue  # already shown inline next to its link text
                if (not include_site_links and host and (urlsplit(m.value).hostname or "").lower() == host
                        and not DATA_LINK.search(m.value)):
                    nav_skipped += 1
                    continue
            elif m.value in haystack:
                continue  # exact duplicate of visible text
            lines.append(f"- **{_inline(m.source)}:** {_inline(m.value)}")
        return lines, nav_skipped


# ---------- Markdown helpers ----------

_WS = re.compile(r"\s+")


def _inline(s: str) -> str:
    return _WS.sub(" ", s or "").strip()


def _cell(c: str | None) -> str:
    return "" if c is None else _inline(c).replace("|", "\\|")


def md_table(rows: list[list[str | None]], pad_limit: int = 48) -> str:
    """A GitHub-style Markdown table. The first row is the header.

    Columns are padded to equal width (up to ``pad_limit`` chars) so the table is
    also readable as plain text. Ragged rows are padded with empty cells; merged
    slots (None) are empty.
    """
    rows = [[_cell(c) for c in r] for r in rows if any(c for c in r)]
    if not rows:
        return ""
    ncol = max(len(r) for r in rows)
    rows = [r + [""] * (ncol - len(r)) for r in rows]
    if not any(rows[0]):
        rows[0] = [f"col {i + 1}" for i in range(ncol)]
    width = [min(max(3, *(len(r[i]) for r in rows)), pad_limit) for i in range(ncol)]

    def line(r):
        return "| " + " | ".join(c.ljust(w) for c, w in zip(r, width)) + " |"

    return "\n".join([line(rows[0]), "| " + " | ".join("-" * w for w in width) + " |", *map(line, rows[1:])])


def demote_headings(md: str, by: int) -> str:
    """Push the body's own headings below the file's section headings (# -> ###), outside code fences."""
    out, fence = [], None
    for ln in md.split("\n"):
        m = re.match(r"(`{3,})", ln)
        if m:
            fence = None if fence and ln.startswith(fence) else (fence or m.group(1))
        elif fence is None and (h := re.match(r"(#{1,6}) ", ln)):
            ln = "#" * min(6, len(h.group(1)) + by) + ln[len(h.group(1)):]
        out.append(ln)
    return "\n".join(out)


def _ocr_block(text: str, rows: list[list[str]]) -> str:
    """OCR output as a table when it looks like one, else as a quoted text block."""
    if sum(len(r) >= 2 for r in rows) >= 2:
        return md_table(rows)
    return "\n".join("> " + ln for ln in text.splitlines() if ln.strip())
