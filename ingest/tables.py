"""Extract everything from a PDF (pdfplumber, OCR fallback) or CSV: all tables and all text.

Per page:
1. pdfplumber reads the text layer and the tables (ruled first, then
   whitespace-aligned if a page has no ruled table).
2. The result is quality-checked. A page with no text layer (a scan), or whose
   text is garbled (``(cid:NN)`` glyphs, U+FFFD, private-use or control
   characters, mostly non-word symbols), is rendered and read by Tesseract
   instead; a table whose cells are garbled is re-read from its own region.
3. The page becomes Markdown: text lines and tables in reading order (top to
   bottom), so a table sits where it appears on the page, not appended after it.
"""
from __future__ import annotations

import csv
import re
import unicodedata
from pathlib import Path

import pdfplumber

from .bundle import Extraction, ImageItem, Table, md_table

TEXT_ALIGNED = {"vertical_strategy": "text", "horizontal_strategy": "text"}
_WS = re.compile(r"\s+")
_CID = re.compile(r"\(cid:\d+\)")
OCR_DPI = 300
MIN_PAGE_CHARS = 25  # fewer visible characters than this on a page = treat as a scan


def _clean(cell):
    return None if cell is None else _WS.sub(" ", str(cell)).strip()


def _clean_rows(raw):
    rows = [[_clean(c) for c in row] for row in raw]
    return [r for r in rows if any(r)]  # drop rows that are entirely blank


def garbled_ratio(text: str) -> float:
    """Share of non-space characters that are unreadable extraction junk."""
    chars = [c for c in _CID.sub("\ufffd", text) if not c.isspace()]
    if not chars:
        return 0.0
    bad = 0
    for c in chars:
        cat = unicodedata.category(c)
        if c == "\ufffd" or cat in ("Co", "Cc", "Cs", "Cn"):
            bad += 1
        elif not (c.isalnum() or cat.startswith(("P", "S", "M"))):
            bad += 1
    sym = sum(unicodedata.category(c).startswith("S") for c in chars)
    # Mis-mapped fonts often come out as long runs of symbols; real text is mostly letters/digits.
    return max(bad / len(chars), (sym / len(chars) - 0.3) if sym / len(chars) > 0.3 else 0.0)


def text_needs_ocr(text: str, max_garbled: float = 0.05) -> str | None:
    """Why this text layer should be replaced by OCR, or None if it is fine."""
    visible = len(_WS.sub("", text))
    if visible < MIN_PAGE_CHARS:
        return "no usable text layer"
    if (g := garbled_ratio(text)) > max_garbled:
        return f"garbled text layer ({g:.0%} unreadable characters)"
    return None


def _page_png(page, bbox=None, resolution: int = OCR_DPI) -> bytes:
    import io

    region = page.crop(bbox) if bbox else page
    buf = io.BytesIO()
    region.to_image(resolution=resolution).original.save(buf, "PNG")
    return buf.getvalue()


def _ocr(png: bytes):
    from .images import LowConfidence, ocr_bytes

    try:
        return ocr_bytes(png)
    except LowConfidence:
        return ocr_bytes(png, min_confidence=0)


class _TrimmedTable:
    """A text-aligned table with its sentence rows removed (same interface as pdfplumber's Table)."""

    def __init__(self, rows: list[list[str | None]], bbox):
        self._rows, self.bbox = rows, bbox

    def extract(self):
        return self._rows


def _real_rows_only(t, page):
    """Drop rows of a whitespace-aligned table that are really sentences cut into columns.

    pdfplumber's text strategy slices every line on the page at the column
    boundaries, so a title or footer becomes "Acme Labs payr | oll, Novembe | r".
    A real row's cells, joined with spaces, read as a line of the page; a sliced
    sentence only does when joined *without* spaces (the cuts fall inside words).
    """
    def squash(x: str) -> str:
        return _WS.sub(" ", x).strip()

    lines = {squash(ln["text"]) for ln in page.extract_text_lines(return_chars=False)}
    kept, boxes = [], []
    for cells, row in zip(t.extract(), t.rows):
        cells_s = [squash(c) for c in cells if c and c.strip()]
        spaced = " ".join(cells_s)
        if len(cells_s) > 1 and spaced not in lines and any(
                ln.replace(" ", "") == "".join(cells_s).replace(" ", "") for ln in lines):
            continue  # a sentence cut mid-word
        kept.append(cells)
        boxes.append(row.bbox)
    if sum(1 for r in kept if sum(1 for c in r if c) >= 2) < 2:
        return None  # not a table any more
    while kept and sum(1 for c in kept[0] if c) < 2:  # single-cell lines at the edges are text
        kept.pop(0), boxes.pop(0)
    while kept and sum(1 for c in kept[-1] if c) < 2:
        kept.pop(), boxes.pop()
    bbox = (min(b[0] for b in boxes), min(b[1] for b in boxes), max(b[2] for b in boxes), max(b[3] for b in boxes))
    return _TrimmedTable(kept, bbox)


def _page_blocks(page, tables) -> list[str]:
    """Markdown blocks for one page: text lines outside tables + the tables, by vertical position."""
    bboxes = [t.bbox for t in tables]

    def outside_tables(obj) -> bool:
        if "x0" not in obj or "top" not in obj:
            return True
        cx, cy = (obj["x0"] + obj["x1"]) / 2, (obj["top"] + obj["bottom"]) / 2
        return not any(x0 <= cx <= x1 and top <= cy <= bottom for x0, top, x1, bottom in bboxes)

    outside = page.filter(outside_tables) if bboxes else page  # by centre: edge-touching text is kept
    items: list[tuple[float, str]] = []
    para: list[str] = []
    para_top, prev_bottom = 0.0, None
    for ln in outside.extract_text_lines(return_chars=False):
        gap = None if prev_bottom is None else ln["top"] - prev_bottom
        if para and gap is not None and gap > 0.8 * (ln["bottom"] - ln["top"]):
            items.append((para_top, "\n".join(para)))  # blank-line gap starts a new paragraph
            para = []
        if not para:
            para_top = ln["top"]
        para.append(ln["text"])
        prev_bottom = ln["bottom"]
    if para:
        items.append((para_top, "\n".join(para)))
    return [x for _top, x in sorted(items + [(t.bbox[1], "TABLE") for t in tables], key=lambda x: x[0])]


def _hidden_filter(bboxes, pad: float = 0.5):
    """pdfplumber object filter: drop characters whose centre lies in a hidden span."""
    def keep(obj) -> bool:
        if obj.get("object_type") != "char":
            return True
        cx, cy = (obj["x0"] + obj["x1"]) / 2, (obj["top"] + obj["bottom"]) / 2
        return not any(x0 - pad <= cx <= x1 + pad and y0 - pad <= cy <= y1 + pad for x0, y0, x1, y1 in bboxes)
    return keep


def _check_hidden(path: Path, ex: Extraction, verify_ocr: bool):
    """Run the PyMuPDF hidden-content analysis; returns {page: bboxes} to remove."""
    try:
        from .pdf_hidden import analyze_pdf
    except ImportError:
        ex.notes.append("hidden-text check skipped: PyMuPDF is not installed")
        return None
    try:
        res = analyze_pdf(path, ocr=verify_ocr)
    except Exception as exc:  # a PDF PyMuPDF cannot parse still gets plain extraction
        ex.notes.append(f"hidden-text check failed: {exc.__class__.__name__}: {exc}")
        return None
    ex.hidden_findings += res.findings
    ex.metadata += res.metadata
    pages = [pg for pg in res.pages if "text_layer_vs_ocr" in pg]
    if pages:
        tot = sum(pg["text_layer_vs_ocr"]["words_in_text"] for pg in pages)
        unseen = sum(pg["text_layer_vs_ocr"]["words_unseen"] for pg in pages)
        ex.visibility = {
            "status": "ok", "method": "PyMuPDF render (200 dpi) + Tesseract, per page",
            "words_in_text": tot, "words_unseen": unseen, "ratio": round(unseen / tot, 3) if tot else 0.0,
            "signal": res.signal, "words_unseen_after_removal": 0, "pages": res.pages,
        }
    elif verify_ocr:
        ex.visibility = {"status": "skipped: tesseract is not installed or no pages checked"}
    return res


def _final_text_check(ex: Extraction, no: int, text: str, vocab) -> None:
    """Diff the text we actually output against the page's OCR: what is left unseen was missed."""
    from .bundle import HiddenFinding
    from .visual_check import diff

    d = diff(text, vocab)
    ex.visibility["words_unseen_after_removal"] = ex.visibility.get("words_unseen_after_removal", 0) + d.words_unseen
    for pg in ex.visibility.get("pages", []):
        if pg["page"] == no:
            pg["final_text_vs_ocr"] = d.to_dict()
    for ln in d.suspicious_lines:
        ex.hidden_findings.append(HiddenFinding(
            f"p{no} text line {ln['line']}", "not visible when rendered", "removed",
            f"{ln['unseen']} words absent from the rendered page: hidden by a trick the checks above missed, "
            f"or an OCR miss", ln["text"]))


def extract_pdf(path: str | Path, max_pages: int = 200, *, ocr: bool = True, force_ocr: bool = False,
                check_hidden: bool = True, verify_ocr: bool = True) -> Extraction:
    from .images import tesseract_available

    path = Path(path)
    ex = Extraction(kind="pdf", source=path.name)
    try:
        pdf = pdfplumber.open(path)
    except Exception as exc:  # corrupt / not a PDF / encrypted
        raise ValueError(f"{path.name}: cannot open PDF ({exc.__class__.__name__})") from None
    can_ocr = (ocr or force_ocr) and tesseract_available()
    if (ocr or force_ocr) and not can_ocr:
        ex.notes.append("OCR fallback unavailable: tesseract is not installed")

    res = _check_hidden(path, ex, verify_ocr and can_ocr) if check_hidden else None
    hidden = res.hidden_bboxes if res else {}
    vocabs = res.vocabs if res else {}
    with pdf:
        title = str((pdf.metadata or {}).get("Title") or "").strip()
        ex.title = "" if title.lower() in ("untitled", "(anonymous)", "anonymous") else title
        pages = pdf.pages[:max_pages]
        if len(pdf.pages) > max_pages:
            ex.notes.append(f"only the first {max_pages} of {len(pdf.pages)} pages were read")
        any_ruled = any(pg.find_tables() for pg in pages)

        texts, md = [], []
        for no, page in enumerate(pages, start=1):
            if hidden.get(no):
                if page.rotation or tuple(page.cropbox) != tuple(page.mediabox):
                    ex.notes.append(f"page {no}: rotated/cropped page, hidden spans reported but not removed")
                else:
                    page = page.filter(_hidden_filter(hidden[no]))
            for k, _im in enumerate(page.images, start=1):
                ex.images.append(ImageItem(f"{path.name} p{no} image {k}", f"pdf:p{no}:{k}"))
            raw_text = page.extract_text() or ""
            why = "OCR forced" if force_ocr else text_needs_ocr(raw_text)

            if why and can_ocr:
                text, rows, checks = _ocr(_page_png(page))
                ex.address_checks += checks
                ex.notes.append(f"page {no}: read by OCR ({why})")
                texts.append(f"--- page {no} ---\n{text}")
                page_md = [f"# Page {no}"]
                if sum(len(r) >= 2 for r in rows) >= 2:  # looks tabular
                    ex.tables.append(Table(f"{path.name} p{no} (OCR)", rows, "ocr"))
                    page_md += ["", md_table(rows)]
                else:
                    page_md += ["", text]
                md.append("\n".join(page_md))
                continue
            if why:
                ex.notes.append(f"page {no}: {why}, but OCR is off")

            texts.append(f"--- page {no} ---\n{raw_text}")
            if no in vocabs:
                _final_text_check(ex, no, raw_text, vocabs[no])
            found = page.find_tables()
            method = "pdfplumber/lines"
            if not found and not any_ruled:
                # No ruled tables anywhere: a whitespace-aligned reading (a guess, labelled as such).
                found, method = page.find_tables(TEXT_ALIGNED), "pdfplumber/text-aligned"
                found = [x for t in found if (x := _real_rows_only(t, page))]
            page_tables = []
            for t_no, t in enumerate(found, start=1):
                rows = _clean_rows(t.extract())
                if not rows:
                    continue
                src = f"{path.name} p{no} table {t_no}"
                cells = " ".join(c for r in rows for c in r if c)
                if can_ocr and text_needs_ocr(cells, max_garbled=0.05) not in (None, "no usable text layer"):
                    ocr_text, ocr_rows, checks = _ocr(_page_png(page, t.bbox))
                    if ocr_rows:
                        ex.address_checks += checks
                        ex.notes.append(f"{src}: cells were garbled, re-read by OCR")
                        rows, method_used = ocr_rows, "ocr"
                    else:
                        method_used = method
                else:
                    method_used = method
                ex.tables.append(Table(src, rows, method_used))
                page_tables.append((t, rows))

            blocks = _page_blocks(page, [t for t, _ in page_tables])
            tables_iter = iter(page_tables)
            page_md = [f"# Page {no}"]
            for b in blocks:
                page_md.append(md_table(next(tables_iter)[1]) if b == "TABLE" else b)
            md.append("\n\n".join(page_md))
        ex.text = "\n".join(texts).strip()
        ex.body_md = "\n\n".join(md)
    ex.drop_lines([f.excerpt for f in ex.hidden_findings if f.kind == "not visible when rendered"])
    return ex


def ocr_pdf_images(path: str | Path, ex: Extraction, resolution: int = 200, max_images: int = 25) -> None:
    """Render each embedded image's area of the page and OCR it (fills ex.images in place)."""
    from .images import ImageSkipped, LowConfidence, ocr_bytes, tesseract_available

    if not ex.images:
        return
    if not tesseract_available():
        for it in ex.images:
            it.status = "not read: tesseract is not installed"
        return
    import io

    with pdfplumber.open(path) as pdf:
        for n, it in enumerate(ex.images):
            if n >= max_images:
                it.status = f"not read: cap of {max_images} images reached"
                continue
            _, p, k = it.url.split(":")
            page = pdf.pages[int(p[1:]) - 1]
            im = page.images[int(k) - 1]
            bbox = (max(im["x0"], 0), max(im["top"], 0), min(im["x1"], page.width), min(im["bottom"], page.height))
            if bbox[2] <= bbox[0] or bbox[3] <= bbox[1]:
                it.status = "not read: image lies outside the page"
                continue
            buf = io.BytesIO()
            page.crop(bbox).to_image(resolution=resolution).original.save(buf, "PNG")
            try:
                it.ocr_text, it.ocr_rows, it.address_checks = ocr_bytes(buf.getvalue())
                it.status = "ocr" if it.ocr_text else "no text found"
            except (ImageSkipped, LowConfidence) as exc:
                it.status = f"not read: {exc}"
            except (ValueError, RuntimeError) as exc:
                it.status = f"error: {exc}"


def extract_csv(path: str | Path, max_bytes: int = 5_000_000) -> Extraction:
    path = Path(path)
    data = path.read_bytes()
    if len(data) > max_bytes:
        raise ValueError(f"{path.name}: {len(data)} bytes exceeds cap of {max_bytes}")
    text = data.decode("utf-8-sig", errors="replace")
    try:
        dialect = csv.Sniffer().sniff(text[:4096], delimiters=",;\t|")
    except csv.Error:
        dialect = csv.excel
    rows = _clean_rows(csv.reader(text.splitlines(), dialect))
    return Extraction(kind="csv", source=path.name, text=text.strip(), body_md=md_table(rows),
                      tables=[Table(path.name, rows, "csv")])
