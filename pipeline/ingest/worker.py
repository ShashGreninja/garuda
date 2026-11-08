"""Isolated document worker: raw PDF/image bytes on stdin -> JSON on stdout.

Runs as `python -I worker.py <kind> <max_pages> <max_ocr_pages>` in a fresh process with an
empty environment and a throwaway working directory. It imports nothing from the
pipeline package (the -I flag ignores cwd and PYTHONPATH), never touches the network,
and is killed by the parent on timeout. On Linux it additionally drops network/exec
syscalls with seccomp (when libseccomp is present) and sets CPU/memory/file-size rlimits.

What it reports per page:
  * visible rows: text a human can see, rebuilt into rows by baseline (table cells joined by " | ")
  * hidden spans: text present in the PDF but not visible, with the reason
      - tiny font (< 4 pt), off-page, render mode 3 / opacity 0, switched-off layer (OCG),
      - no contrast in the rendered page (white-on-white, covered by a shape/image)
    (approach adapted from branch f0101_web_extract_and_detect_cpy_paste, ingest/pdf_hidden.py)
  * OCR rows for scanned pages, and an OCR read of pages that carry addresses, so the
    controller can cross-check the text layer against what is actually rendered.
"""
import json
import os
import sys

MIN_FONT_PT = 4.0
MIN_CONTRAST = 40
ZOOM = 1.5
OCR_ZOOM = 2.0
MAX_PAGE_CHARS = 60_000


def restrict():
    if os.name != "posix":
        return "windows: subprocess + timeout + size limits only"
    try:
        import resource
        resource.setrlimit(resource.RLIMIT_CPU, (240, 241))
        resource.setrlimit(resource.RLIMIT_AS, (6 << 30, 6 << 30))
        resource.setrlimit(resource.RLIMIT_FSIZE, (0, 0))
    except Exception:
        pass
    try:
        import ctypes as C
        import errno
        lib = C.CDLL("libseccomp.so.2")
        lib.seccomp_init.restype = C.c_void_p
        lib.seccomp_init.argtypes = [C.c_uint32]
        lib.seccomp_rule_add.argtypes = [C.c_void_p, C.c_uint32, C.c_int, C.c_uint]
        lib.seccomp_load.argtypes = [C.c_void_p]
        lib.seccomp_syscall_resolve_name.argtypes = [C.c_char_p]
        ctx = lib.seccomp_init(0x7FFF0000)
        for name in ("socket", "socketpair", "connect", "ptrace", "execve", "execveat", "io_uring_setup"):
            num = lib.seccomp_syscall_resolve_name(name.encode())
            if num >= 0:
                lib.seccomp_rule_add(ctx, 0x50000 | errno.EPERM, num, 0)
        if lib.seccomp_load(ctx):
            return "linux: rlimits only (seccomp load failed)"
        return "linux: seccomp + rlimits"
    except OSError:
        return "linux: rlimits only (libseccomp not found)"


_ocr_engine = None


def ocr_pixmap(pix):
    global _ocr_engine
    import numpy as np
    if _ocr_engine is None:
        from rapidocr_onnxruntime import RapidOCR
        _ocr_engine = RapidOCR(intra_op_num_threads=2, inter_op_num_threads=1)
    arr = np.frombuffer(pix.samples, np.uint8).reshape(pix.height, pix.width, pix.n)[:, :, :3][:, :, ::-1].copy()
    result, _ = _ocr_engine(arr)
    items = []
    for box, text, score in result or []:
        xs = [p[0] for p in box]
        ys = [p[1] for p in box]
        items.append({"text": text, "x0": min(xs), "x1": max(xs), "y0": min(ys), "y1": max(ys), "conf": float(score)})
    return rows_from_items(items, gap=25.0)


def rows_from_items(items, gap):
    """Group text items into rows by vertical overlap, then join left-to-right.
    A horizontal gap wider than `gap` units becomes a ' | ' cell separator."""
    items = sorted(items, key=lambda it: ((it["y0"] + it["y1"]) / 2, it["x0"]))
    rows = []
    for it in items:
        mid = (it["y0"] + it["y1"]) / 2
        h = max(1.0, it["y1"] - it["y0"])
        if rows and abs(rows[-1]["mid"] - mid) <= max(3.0, 0.45 * h):
            rows[-1]["items"].append(it)
        else:
            rows.append({"mid": mid, "items": [it]})
    out = []
    for r in rows:
        cells = sorted(r["items"], key=lambda it: it["x0"])
        text = ""
        prev_x1 = None
        for c in cells:
            if prev_x1 is not None:
                g = c["x0"] - prev_x1
                text += " | " if g > gap else (" " if g > 1.0 else "")
            text += c["text"].strip() if not text else c["text"].rstrip()
            prev_x1 = c["x1"]
        if text.strip():
            out.append(text.strip())
    return out


def contrast(pix, bbox):
    import numpy as np
    x0, y0, x1, y1 = (int(v * ZOOM) for v in bbox)
    x0, y0 = max(0, x0), max(0, y0)
    x1, y1 = min(pix.width, x1), min(pix.height, y1)
    if x1 - x0 < 1 or y1 - y0 < 1:
        return None
    a = np.frombuffer(pix.samples, np.uint8).reshape(pix.height, pix.width, pix.n)[y0:y1, x0:x1, :3]
    g = a.mean(axis=2)
    return int(g.max() - g.min())


def spans_of(page):
    import pymupdf
    out = []
    d = page.get_text("dict", clip=pymupdf.INFINITE_RECT())
    for b in d["blocks"]:
        for ln in b.get("lines", []):
            for s in ln["spans"]:
                if s["text"].strip():
                    out.append({"text": s["text"], "bbox": tuple(s["bbox"]), "size": s["size"],
                                "alpha": s.get("alpha", 255), "color": s.get("color", 0)})
    return out


def on_page_share(bbox, rect):
    ix0, iy0 = max(bbox[0], rect.x0), max(bbox[1], rect.y0)
    ix1, iy1 = min(bbox[2], rect.x1), min(bbox[3], rect.y1)
    area = max(0.0, bbox[2] - bbox[0]) * max(0.0, bbox[3] - bbox[1])
    inter = max(0.0, ix1 - ix0) * max(0.0, iy1 - iy0)
    return inter / area if area else 1.0


def close(a, b, tol=3.0):
    return all(abs(x - y) <= tol for x, y in zip(a, b)) or (
        a[0] >= b[0] - tol and a[2] <= b[2] + tol and abs(a[1] - b[1]) <= 6 and abs(a[3] - b[3]) <= 6)


MAX_SHEET_ROWS = 5000
MAX_SHEET_COLS = 60
WHITE = {"FFFFFFFF", "00FFFFFF", "FFFFFF"}


def _xlsx_cell_hidden(cell):
    reasons = []
    font = cell.font
    color = getattr(getattr(font, "color", None), "rgb", None)
    if isinstance(color, str) and color.upper() in WHITE:
        fill = getattr(getattr(cell.fill, "fgColor", None), "rgb", None)
        if not (isinstance(fill, str) and fill.upper() not in WHITE and fill not in ("00000000",)):
            reasons.append("white font")
    if font is not None and font.sz is not None and float(font.sz) < MIN_FONT_PT:
        reasons.append(f"tiny font ({float(font.sz):.1f} pt)")
    if (cell.number_format or "").strip() == ";;;":
        reasons.append("number format ';;;' hides the value")
    return reasons


def run_xlsx(raw):
    """Spreadsheets hide data in sheets, rows, columns and formats. Visible cells -> rows; the rest -> hidden."""
    import io
    import openpyxl
    from openpyxl.utils import get_column_letter
    wb = openpyxl.load_workbook(io.BytesIO(raw), data_only=True, read_only=False)
    result = {"isolation": restrict(), "pages": [], "doc_findings": []}
    for no, ws in enumerate(wb.worksheets, 1):
        info = {"page": no, "rows": [], "hidden": [], "sheet": ws.title}
        sheet_hidden = ws.sheet_state != "visible"
        if ws.max_row > MAX_SHEET_ROWS or ws.max_column > MAX_SHEET_COLS:
            raise ValueError(f"sheet {ws.title!r} too large ({ws.max_row}x{ws.max_column})")
        hidden_cols = {c for c in range(1, ws.max_column + 1)
                       if ws.column_dimensions[get_column_letter(c)].hidden}
        for r in range(1, ws.max_row + 1):
            row_hidden = bool(ws.row_dimensions[r].hidden)
            cells = []
            for c in range(1, ws.max_column + 1):
                cell = ws.cell(r, c)
                if cell.value is None:
                    cells.append("")
                    continue
                text = str(cell.value).strip()
                reasons = (["hidden sheet"] if sheet_hidden else []) + (["hidden row"] if row_hidden else []) + \
                    (["hidden column"] if c in hidden_cols else []) + _xlsx_cell_hidden(cell)
                if reasons:
                    info["hidden"].append({"text": text[:300], "reason": f"{ws.title}!{cell.coordinate}: "
                                                                       + ", ".join(reasons)})
                    cells.append("")
                else:
                    cells.append(text)
            while cells and not cells[-1]:
                cells.pop()
            if any(cells):
                info["rows"].append(" | ".join(cells))
        result["pages"].append(info)
    return result


def run_docx(raw):
    """Word hides text with the 'hidden' (vanish) property, white colour and tiny sizes."""
    import io
    import docx
    from docx.oxml.ns import qn
    d = docx.Document(io.BytesIO(raw))
    result = {"isolation": restrict(), "pages": [], "doc_findings": []}
    info = {"page": 1, "rows": [], "hidden": []}

    def visible_text(paragraph):
        out = []
        for run in paragraph.runs:
            t = run.text
            if not t.strip():
                out.append(t)
                continue
            reasons = []
            rpr = run._element.rPr
            if run.font.hidden or (rpr is not None and rpr.find(qn("w:specVanish")) is not None):
                reasons.append("hidden (vanish) property")
            rgb = run.font.color.rgb if run.font.color is not None and run.font.color.type is not None else None
            if rgb is not None and str(rgb).upper() == "FFFFFF":
                reasons.append("white text")
            if run.font.size is not None and run.font.size.pt < MIN_FONT_PT:
                reasons.append(f"tiny font ({run.font.size.pt:.1f} pt)")
            if reasons:
                info["hidden"].append({"text": t[:300], "reason": ", ".join(reasons)})
            else:
                out.append(t)
        return "".join(out).strip()

    body = d.element.body
    from docx.table import Table
    from docx.text.paragraph import Paragraph
    for child in body.iterchildren():
        if child.tag == qn("w:p"):
            text = visible_text(Paragraph(child, d))
            if text:
                info["rows"].append(text)
        elif child.tag == qn("w:tbl"):
            for row in Table(child, d).rows:
                cells = [" ".join(filter(None, (visible_text(p) for p in cell.paragraphs))) for cell in row.cells]
                if any(cells):
                    info["rows"].append(" | ".join(c.strip() for c in cells))
    if len("\n".join(info["rows"])) > MAX_PAGE_CHARS * 5:
        raise ValueError("document text too large")
    result["pages"].append(info)
    return result


def run(kind, max_pages, max_ocr):
    import re
    import pymupdf
    if kind == "xlsx":
        return run_xlsx(sys.stdin.buffer.read())
    if kind == "docx":
        return run_docx(sys.stdin.buffer.read())
    raw = sys.stdin.buffer.read()
    result = {"isolation": restrict(), "pages": [], "doc_findings": []}
    filetype = "pdf" if kind == "pdf" else kind
    doc = pymupdf.open(stream=raw, filetype=filetype)
    if doc.needs_pass:
        raise ValueError("encrypted PDF")
    if len(doc) > max_pages:
        raise ValueError(f"too many pages: {len(doc)} > {max_pages}")
    if kind == "pdf":
        for i in range(doc.embfile_count()):
            info = doc.embfile_info(i)
            result["doc_findings"].append({"kind": "embedded_file", "text": str(info.get("filename"))[:100]})
        for xref in range(1, min(doc.xref_length(), 20000)):
            try:
                obj = doc.xref_object(xref, compressed=True)
            except Exception:
                continue
            if re.search(r"/(JS|JavaScript)\b", obj):
                result["doc_findings"].append({"kind": "javascript", "text": f"object {xref}"})
                break
    ocgs = doc.get_ocgs() if kind == "pdf" else {}
    off = [v["name"] for v in (ocgs or {}).values() if not v.get("on", True)]
    all_on = None
    if off:
        result["doc_findings"].append({"kind": "hidden_layer", "text": ", ".join(map(str, off))[:200]})
        copy = pymupdf.open("pdf", doc.tobytes())
        copy.set_layer(-1, basestate="ON", on=list(copy.get_ocgs()), off=[])
        all_on = pymupdf.open("pdf", copy.tobytes())
    ocr_used = 0
    addr_rx = re.compile(r"0[xX][0-9a-fA-F]{40}")
    for i, page in enumerate(doc):
        rect = page.rect
        if not (0 < rect.width <= 5000 and 0 < rect.height <= 5000):
            raise ValueError("page size out of range")
        info = {"page": i + 1, "rows": [], "hidden": [], "ocr_rows": [], "scanned": False, "annotations": []}
        if kind != "pdf":
            pix = page.get_pixmap(matrix=pymupdf.Matrix(OCR_ZOOM, OCR_ZOOM), alpha=False)
            info["rows"] = ocr_pixmap(pix)
            info["scanned"] = True
            result["pages"].append(info)
            continue
        spans = spans_of(page)
        if all_on is not None:
            shown = {(s["text"], tuple(round(v) for v in s["bbox"])) for s in spans}
            for s in spans_of(all_on[i]):
                if (s["text"], tuple(round(v) for v in s["bbox"])) not in shown:
                    s["reason"] = "in a switched-off layer"
                    spans.append(s)
        pix = page.get_pixmap(matrix=pymupdf.Matrix(ZOOM, ZOOM), alpha=False, annots=True)
        invisible = [tuple(t["bbox"]) for t in page.get_texttrace() if t.get("type") == 3 or t.get("opacity", 1) == 0]
        has_images = bool(page.get_images())
        visible = []
        for s in spans:
            reasons = [s.pop("reason")] if "reason" in s else []
            if not reasons:
                if s["size"] < MIN_FONT_PT:
                    reasons.append(f"tiny font ({s['size']:.1f} pt)")
                if on_page_share(s["bbox"], rect) < 0.5:
                    reasons.append("outside the visible page")
                inv = s["alpha"] == 0 or any(close(s["bbox"], b) for b in invisible)
                c = contrast(pix, s["bbox"])
                if inv and not (has_images and c is not None and c >= MIN_CONTRAST):
                    reasons.append("invisible text (render mode 3 / opacity 0)")
                elif not inv and c is not None and c < MIN_CONTRAST and s["size"] >= MIN_FONT_PT:
                    reasons.append(f"not visible when rendered (contrast {c}/255, colour #{s['color']:06x})")
            if reasons:
                info["hidden"].append({"text": s["text"][:300], "reason": "; ".join(reasons)})
            else:
                x0, y0, x1, y1 = s["bbox"]
                visible.append({"text": s["text"], "x0": x0, "x1": x1, "y0": y0, "y1": y1})
        info["rows"] = rows_from_items(visible, gap=12.0)
        if sum(len(r) for r in info["rows"]) > MAX_PAGE_CHARS:
            raise ValueError("page text too large")
        for a in page.annots() or []:
            flags = pymupdf.PDF_ANNOT_IS_HIDDEN | pymupdf.PDF_ANNOT_IS_NO_VIEW
            content = (a.info.get("content") or "").strip()
            if content:
                info["annotations"].append({"text": content[:300], "hidden": bool(a.flags & flags)})
        needs_ocr = not info["rows"] or any(addr_rx.search(r) for r in info["rows"]) or (has_images and invisible)
        if needs_ocr and ocr_used < max_ocr:
            ocr_used += 1
            opix = page.get_pixmap(matrix=pymupdf.Matrix(OCR_ZOOM, OCR_ZOOM), alpha=False)
            ocr_rows = ocr_pixmap(opix)
            if not info["rows"]:
                info["rows"] = ocr_rows
                info["scanned"] = True
            else:
                info["ocr_rows"] = ocr_rows
        elif needs_ocr:
            info["ocr_skipped"] = True
        result["pages"].append(info)
    return result


if __name__ == "__main__":
    try:
        kind, max_pages, max_ocr = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
        sys.stdout.write(json.dumps(run(kind, max_pages, max_ocr)))
    except Exception as exc:  # the parent turns this into a user-facing message
        sys.stdout.write(json.dumps({"error": f"{type(exc).__name__}: {str(exc)[:200]}"}))
        sys.exit(2)
