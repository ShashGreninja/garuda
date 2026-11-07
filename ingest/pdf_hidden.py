"""Find PDF content a human cannot see (PyMuPDF), so it can be removed before extraction.

Per page:

* **Spans** (``page.get_text("dict")``, unclipped): every text span with its font
  size, colour, opacity and position. A span is hidden when it is
  - smaller than ``MIN_FONT_PT`` (default 4 pt),
  - outside the page rectangle (mostly or fully),
  - drawn invisibly (render mode 3 / alpha 0 / opacity 0),
  - in an optional-content layer (OCG) that is switched off, or
  - **not visible in the rendered page**: the span's area of ``page.get_pixmap()``
    has no contrast (white-on-white, background-coloured, covered by a shape or
    an image). This one check covers every colour trick without having to know
    the background colour.
* **Annotations**: hidden / no-view ones are reported and not used; visible
  ones with text (sticky notes, free text) are kept as metadata; link targets too.
* **Attachments** (embedded files, file-attachment annotations) and **JavaScript**
  are reported, never extracted or run.
* **Render-and-OCR diff** (``ocr=True``): the page is rendered and OCR'd; words of
  the text layer that OCR does not see are counted. A large share is an attack
  signal. The extractor diffs its *final* text (after removal) against the same
  OCR too: lines still unseen there were hidden by a trick these checks missed.

Invisible text over visible ink is normal in searchable scans (an OCR layer on
top of the page image). Such spans are kept when OCR of the rendered page sees
their words, and reported as hidden otherwise.
"""
from __future__ import annotations

import re
from dataclasses import dataclass, field

from .bundle import HiddenFinding, MetaItem

MIN_FONT_PT = 4.0
MIN_CONTRAST = 40  # grey levels between the darkest and lightest pixel of a visible span
OFF_PAGE_SHARE = 0.5  # hidden if less than half of the span lies on the page
RENDER_ZOOM = 2.0  # 144 dpi for the contrast check
OCR_DPI = 200


@dataclass
class Span:
    page: int
    text: str
    bbox: tuple[float, float, float, float]
    size: float
    color: int
    alpha: int
    reasons: list[str] = field(default_factory=list)
    words_seen_by_ocr: bool | None = None


@dataclass
class PdfVisibility:
    hidden_bboxes: dict[int, list[tuple[float, float, float, float]]] = field(default_factory=dict)
    findings: list[HiddenFinding] = field(default_factory=list)
    metadata: list[MetaItem] = field(default_factory=list)  # visible annotations, link targets
    pages: list[dict] = field(default_factory=list)  # per-page OCR diff
    notes: list[str] = field(default_factory=list)
    vocabs: dict = field(default_factory=dict)  # page -> OCR Vocabulary, for diffing the final text

    @property
    def signal(self) -> bool:
        return any(p.get("signal") for p in self.pages)


def _hex(c: int) -> str:
    return f"#{c:06x}"


def _spans(page, page_no: int) -> list[Span]:
    import pymupdf

    out = []
    d = page.get_text("dict", clip=pymupdf.INFINITE_RECT())
    for b in d["blocks"]:
        for ln in b.get("lines", []):
            for s in ln["spans"]:
                if s["text"].strip():
                    out.append(Span(page_no, s["text"], tuple(s["bbox"]), s["size"], s["color"], s.get("alpha", 255)))
    return out


def _key(s: Span) -> tuple:
    return (s.text, tuple(round(v) for v in s.bbox))


def _contrast(pix, bbox, zoom: float) -> int | None:
    """Max-min grey level inside ``bbox`` of the rendered page (None if off the pixmap)."""
    import numpy as np

    x0, y0, x1, y1 = (int(v * zoom) for v in bbox)
    x0, y0 = max(0, x0), max(0, y0)
    x1, y1 = min(pix.width, x1), min(pix.height, y1)
    if x1 - x0 < 1 or y1 - y0 < 1:
        return None
    a = np.frombuffer(pix.samples, dtype=np.uint8).reshape(pix.height, pix.width, pix.n)[y0:y1, x0:x1, :3]
    grey = a.mean(axis=2)
    return int(grey.max() - grey.min())


def _area(b) -> float:
    return max(0.0, b[2] - b[0]) * max(0.0, b[3] - b[1])


def _on_page_share(bbox, rect) -> float:
    inter = (max(bbox[0], rect.x0), max(bbox[1], rect.y0), min(bbox[2], rect.x1), min(bbox[3], rect.y1))
    a = _area(bbox)
    return _area(inter) / a if a else 1.0


def analyze_pdf(path, *, ocr: bool = True, max_pages: int = 200, ocr_max_pages: int = 20) -> PdfVisibility:
    import pymupdf

    from .visual_check import Vocabulary, diff, ocr_png_words

    res = PdfVisibility()
    doc = pymupdf.open(str(path))
    try:
        _document_level(doc, res)
        ocgs = doc.get_ocgs() or {}
        off_layers = [v["name"] for v in ocgs.values() if not v.get("on", True)]
        all_on_doc = None
        if off_layers:
            # Switching layers on in place does not affect text extraction; a re-opened copy with
            # every layer on does. (pdfplumber ignores layers, so it would extract this text.)
            copy = pymupdf.open("pdf", doc.tobytes())
            copy.set_layer(-1, basestate="ON", on=list(copy.get_ocgs()), off=[])
            all_on_doc = pymupdf.open("pdf", copy.tobytes())
        for i, page in enumerate(doc):
            if i >= max_pages:
                break
            no = i + 1
            spans = _spans(page, no)
            if all_on_doc is not None:
                # Text in switched-off layers: absent from the default view, present with all layers on.
                all_on = _spans(all_on_doc[i], no)
                shown = {_key(s) for s in spans}
                for s in all_on:
                    if _key(s) not in shown:
                        s.reasons.append(f"in a hidden layer ({', '.join(off_layers)})")
                        spans.append(s)

            pix = page.get_pixmap(matrix=pymupdf.Matrix(RENDER_ZOOM, RENDER_ZOOM), alpha=False, annots=True)
            invisible_mode = {tuple(round(v) for v in t["bbox"]) for t in page.get_texttrace()
                              if t["type"] == 3 or t.get("opacity", 1) == 0}
            for s in spans:
                if s.reasons:  # hidden layer: not rendered, nothing else to check
                    continue
                if s.size < MIN_FONT_PT:
                    s.reasons.append(f"tiny font ({s.size:.1f} pt)")
                if _on_page_share(s.bbox, page.rect) < OFF_PAGE_SHARE:
                    s.reasons.append("outside the page")
                invisible = s.alpha == 0 or any(_close(s.bbox, b) for b in invisible_mode)
                contrast = _contrast(pix, s.bbox, RENDER_ZOOM)
                if invisible:
                    s.reasons.append("invisible text (render mode 3 / alpha 0)"
                                     + ("" if not contrast or contrast < MIN_CONTRAST else " over visible ink"))
                elif contrast is not None and contrast < MIN_CONTRAST and s.size >= MIN_FONT_PT:
                    s.reasons.append(f"not visible when rendered (contrast {contrast}/255, "
                                     f"text colour {_hex(s.color)}: same as background or covered)")

            page_report = {"page": no}
            if ocr and i < ocr_max_pages:
                png = page.get_pixmap(dpi=OCR_DPI, alpha=False).tobytes("png")
                vocab = Vocabulary(ocr_png_words(png))
                res.vocabs[no] = vocab
                full_text = "\n".join(s.text for s in spans)
                d_all = diff(full_text, vocab)
                for s in spans:  # searchable scan: keep an invisible layer whose words OCR sees
                    if s.reasons and all("over visible ink" in r for r in s.reasons):
                        s.words_seen_by_ocr = diff(s.text, vocab).ratio <= 0.34
                        if s.words_seen_by_ocr:
                            s.reasons = []
                page_report.update(text_layer_vs_ocr=d_all.to_dict(), signal=d_all.signal)
            res.pages.append(page_report)

            for s in spans:
                if s.reasons:
                    res.hidden_bboxes.setdefault(no, []).append(s.bbox)
                    res.findings.append(HiddenFinding(
                        f"p{no} at ({s.bbox[0]:.0f},{s.bbox[1]:.0f})", "hidden text", "removed",
                        "; ".join(s.reasons), s.text[:200]))
            _annotations(page, no, res)
    finally:
        doc.close()
    return res


def _close(a, b, tol: float = 3.0) -> bool:
    return all(abs(x - y) <= tol for x, y in zip(a, b)) or (
        a[0] >= b[0] - tol and a[2] <= b[2] + tol and abs(a[1] - b[1]) <= 6 and abs(a[3] - b[3]) <= 6)


def _annotations(page, no: int, res: PdfVisibility) -> None:
    import pymupdf

    hidden_flags = pymupdf.PDF_ANNOT_IS_HIDDEN | pymupdf.PDF_ANNOT_IS_NO_VIEW
    for a in page.annots() or []:
        kind = a.type[1]
        text = (a.info.get("content") or "").strip()
        if a.flags & hidden_flags:
            res.findings.append(HiddenFinding(f"p{no} annotation", f"hidden {kind} annotation", "removed",
                                              "annotation flagged hidden / no-view", text[:200]))
        elif kind == "FileAttachment":
            info = a.file_info or {}
            res.findings.append(HiddenFinding(f"p{no} annotation", "file attachment", "reported",
                                              f"attached file {info.get('filename', '?')} ({info.get('size', '?')} bytes), "
                                              "not extracted", ""))
        elif text:
            res.metadata.append(MetaItem(f"annotation p{no} ({kind})", text))
    for ln in page.get_links():
        if uri := ln.get("uri"):
            res.metadata.append(MetaItem(f"link p{no}", uri))


_JS = re.compile(r"/(JS|JavaScript)\b")


def _document_level(doc, res: PdfVisibility) -> None:
    for i in range(doc.embfile_count()):
        info = doc.embfile_info(i)
        res.findings.append(HiddenFinding("document", "embedded file", "reported",
                                          f"{info.get('filename')} ({info.get('size')} bytes), not extracted", ""))
    ocgs = doc.get_ocgs() or {}
    for x, v in ocgs.items():
        if not v.get("on", True):
            res.findings.append(HiddenFinding("document", "hidden layer", "reported",
                                              f"optional-content layer {v.get('name')!r} is switched off", ""))
    for xref in range(1, doc.xref_length()):
        try:
            obj = doc.xref_object(xref, compressed=True)
        except Exception:
            continue
        if _JS.search(obj):
            res.findings.append(HiddenFinding("document", "javascript", "reported",
                                              f"JavaScript action in object {xref} (never run)", ""))
            break
