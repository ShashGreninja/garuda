#!/usr/bin/env python3
"""
extract.py - local text extraction from .txt, .md, .pdf, .docx, .xlsx/.xlsm,
.csv/.tsv and images (png/jpg/...).

Usage:
    python extract.py FILE [FILE ...] [-o OUTDIR] [--json] [--ocr-lang eng]

Everything runs locally (no network, no external API).

Strategy per format
-------------------
pdf / docx / xlsx  (formats that can hide text with colour, size, hidden rows...)
            OCR FIRST. Every page is rendered to an image and OCR'd, so only
            what a human could actually see is extracted: white text, tiny text,
            invisible text, hidden rows/columns/sheets never reach the output.
            docx/xlsx are first rendered to PDF with LibreOffice (soffice).
            The native text layer is used ONLY as a fallback when OCR cannot
            run (tesseract/LibreOffice missing or crashing). Fallback sections
            are marked method="native-fallback" and CAN contain hidden text.
            An OCR run that succeeds but finds nothing is NOT a failure (blank
            page), so it does not trigger the fallback.
txt/md/csv  : decoded directly (encoding fallbacks, delimiter sniffing).
image       : OCR directly.
"""
import argparse
import csv
import io
import json
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

from PIL import Image, ImageOps

try:
    import pytesseract
except ImportError:  # pragma: no cover
    pytesseract = None

OCR_LANG = "eng"
MIN_IMG_PIXELS = 40 * 40       # ignore tiny icons/bullets when OCRing embedded images
OCR_DPI = 300


# --------------------------------------------------------------------------
# OCR helpers
# --------------------------------------------------------------------------
def _prep(img: Image.Image) -> Image.Image:
    """Light preprocessing that helps tesseract without hurting clean images."""
    img = ImageOps.exif_transpose(img)
    if img.mode in ("RGBA", "LA", "P"):
        bg = Image.new("RGB", img.size, "white")
        rgba = img.convert("RGBA")
        bg.paste(rgba, mask=rgba.split()[-1])
        img = bg
    img = img.convert("L")
    # upscale small images; tesseract does poorly below ~20px x-height
    w, h = img.size
    if max(w, h) < 1200:
        scale = 1200 / max(w, h)
        img = img.resize((int(w * scale), int(h * scale)), Image.LANCZOS)
    return ImageOps.autocontrast(img)


class OCRUnavailable(Exception):
    """OCR (or the rendering step in front of it) could not run."""


def ocr_image(img: Image.Image) -> str:
    """OCR one image. Returns "" for blank/tiny images; raises OCRUnavailable if OCR itself fails."""
    if pytesseract is None:
        raise OCRUnavailable("pytesseract is not installed")
    if img.size[0] * img.size[1] < MIN_IMG_PIXELS:
        return ""
    try:
        txt = pytesseract.image_to_string(_prep(img), lang=OCR_LANG, config="--psm 3")
    except Exception as e:  # tesseract binary/language missing, corrupt image, ...
        raise OCRUnavailable(f"{type(e).__name__}: {e}") from e
    return _clean(txt)


def ocr_bytes(data: bytes) -> str:
    try:
        return ocr_image(Image.open(io.BytesIO(data)))
    except Exception:
        return ""


def _clean(t: str) -> str:
    t = t.replace("\x0c", "\n").replace("\r\n", "\n")
    t = re.sub(r"[ \t]+\n", "\n", t)
    t = re.sub(r"\n{3,}", "\n\n", t)
    return t.strip()



# --------------------------------------------------------------------------
# Per-format extractors. Each returns a list of {"section": str, "text": str}
# --------------------------------------------------------------------------
def extract_txt(path: Path):
    raw = path.read_bytes()
    for enc in ("utf-8-sig", "utf-16", "cp1252", "latin-1"):
        try:
            return [{"section": "text", "text": raw.decode(enc)}]
        except (UnicodeDecodeError, UnicodeError):
            continue
    return [{"section": "text", "text": raw.decode("utf-8", errors="replace")}]


def _fitz():
    try:
        import pymupdf as fitz
    except ImportError:
        import fitz
    return fitz


def _ocr_pdf(pdf_path, fallback: bool):
    """Render every page at OCR_DPI and OCR it. With fallback=True a page whose
    OCR fails gets its native text layer instead (marked native-fallback)."""
    doc = _fitz().open(pdf_path)
    if doc.needs_pass:
        raise ValueError("PDF is password protected")
    out = []
    for i, page in enumerate(doc, 1):
        try:
            pix = page.get_pixmap(dpi=OCR_DPI)
            img = Image.frombytes("RGB", (pix.width, pix.height), pix.samples)
            out.append({"section": f"page {i}", "text": ocr_image(img), "method": "ocr"})
        except Exception as e:
            if not fallback:
                raise
            out.append({"section": f"page {i}",
                        "text": _clean(page.get_text("text", sort=True)),
                        "method": "native-fallback",
                        "fallback_reason": f"{type(e).__name__}: {e}"})
    doc.close()
    return out


def extract_pdf(path: Path):
    return _ocr_pdf(path, fallback=True)


def _office_to_ocr(path: Path):
    """docx/xlsx -> PDF (LibreOffice) -> page images -> OCR. Raises on any failure."""
    if not zipfile.is_zipfile(path):      # LibreOffice would happily render junk as plain text
        raise ValueError("not a valid docx/xlsx (not a zip package)")
    soffice = shutil.which("soffice") or shutil.which("libreoffice")
    if not soffice:
        raise OCRUnavailable("LibreOffice (soffice) not found")
    with tempfile.TemporaryDirectory() as td:
        cmd = [soffice, f"-env:UserInstallation=file://{td}/profile", "--headless",
               "--convert-to", "pdf", "--outdir", td, str(Path(path).resolve())]
        subprocess.run(cmd, check=True, capture_output=True, timeout=180)
        pdf = Path(td) / (Path(path).stem + ".pdf")
        if not pdf.exists():
            raise OCRUnavailable("LibreOffice produced no PDF")
        secs = _ocr_pdf(pdf, fallback=False)
    for s_ in secs:
        s_["section"] += " (rendered)"
    return secs


def _with_fallback(path: Path, native_fn):
    try:
        return _office_to_ocr(path)
    except Exception as e:
        secs = native_fn(path)           # may raise (e.g. corrupt file) -> ok False
        for s_ in secs:
            s_["method"] = "native-fallback"
            s_["fallback_reason"] = f"{type(e).__name__}: {e}"
        return secs


def _iter_docx_blocks(document):
    """Yield paragraphs and tables in true document order."""
    from docx.table import Table
    from docx.text.paragraph import Paragraph
    body = document.element.body
    for child in body.iterchildren():
        if child.tag.endswith("}p"):
            yield Paragraph(child, document)
        elif child.tag.endswith("}tbl"):
            yield Table(child, document)


def _native_docx(path: Path):
    import docx
    d = docx.Document(path)
    lines = []
    for block in _iter_docx_blocks(d):
        if block.__class__.__name__ == "Paragraph":
            if block.text.strip():
                style = (block.style.name or "") if block.style is not None else ""
                prefix = "# " if style.startswith("Heading") or style == "Title" else ""
                lines.append(prefix + block.text)
        else:  # table
            for row in block.rows:
                seen, cells = set(), []
                for c in row.cells:           # merged cells repeat; dedupe by id
                    if id(c._tc) in seen:
                        continue
                    seen.add(id(c._tc))
                    cells.append(c.text.strip().replace("\n", " "))
                lines.append(" | ".join(cells))
            lines.append("")
    out = [{"section": "body", "text": "\n".join(lines)}]

    hf = []
    for s in d.sections:
        for part in (s.header, s.footer):
            t = "\n".join(p.text for p in part.paragraphs if p.text.strip())
            if t and t not in hf:
                hf.append(t)
    if hf:
        out.append({"section": "headers/footers", "text": "\n".join(hf)})

    # embedded images -> OCR
    with zipfile.ZipFile(path) as z:
        for name in sorted(z.namelist()):
            if name.startswith("word/media/") and name.lower().endswith(
                    (".png", ".jpg", ".jpeg", ".bmp", ".tif", ".tiff", ".gif", ".webp")):
                t = ocr_bytes(z.read(name))
                if t:
                    out.append({"section": f"image {Path(name).name} (OCR)", "text": t})
    return out


def _native_xlsx(path: Path):
    import openpyxl
    out = []
    # data_only=True gives cached formula results; load twice to also catch formulas w/o cache
    wb_v = openpyxl.load_workbook(path, data_only=True)
    wb_f = openpyxl.load_workbook(path, data_only=False)
    for ws in wb_v.worksheets:
        wsf = wb_f[ws.title]
        rows = []
        for r_v, r_f in zip(ws.iter_rows(), wsf.iter_rows()):
            vals = []
            for cv, cf in zip(r_v, r_f):
                v = cv.value
                if v is None and isinstance(cf.value, str) and cf.value.startswith("="):
                    v = cf.value  # formula never calculated -> show the formula
                vals.append("" if v is None else str(v))
            if any(vals):
                rows.append("\t".join(vals).rstrip("\t"))
        state = "" if ws.sheet_state == "visible" else f" [{ws.sheet_state}]"
        out.append({"section": f"sheet '{ws.title}'{state}", "text": "\n".join(rows)})
    with zipfile.ZipFile(path) as z:
        for name in sorted(z.namelist()):
            if name.startswith("xl/media/"):
                t = ocr_bytes(z.read(name))
                if t:
                    out.append({"section": f"image {Path(name).name} (OCR)", "text": t})
    return out


def extract_docx(path: Path):
    return _with_fallback(path, _native_docx)


def extract_xlsx(path: Path):
    return _with_fallback(path, _native_xlsx)


def extract_csv(path: Path):
    raw = extract_txt(path)[0]["text"]
    try:
        dialect = csv.Sniffer().sniff(raw[:5000], delimiters=",;\t|")
    except csv.Error:
        dialect = csv.excel
    rows = ["\t".join(r) for r in csv.reader(io.StringIO(raw), dialect) if any(r)]
    return [{"section": "rows", "text": "\n".join(rows)}]


def extract_image(path: Path):
    return [{"section": "image (OCR)", "text": ocr_image(Image.open(path))}]


HANDLERS = {
    ".txt": extract_txt, ".md": extract_txt, ".log": extract_txt,
    ".pdf": extract_pdf,
    ".docx": extract_docx,
    ".xlsx": extract_xlsx, ".xlsm": extract_xlsx,
    ".csv": extract_csv, ".tsv": extract_csv,
    ".png": extract_image, ".jpg": extract_image, ".jpeg": extract_image,
    ".tif": extract_image, ".tiff": extract_image, ".bmp": extract_image, ".webp": extract_image,
}


def extract(path) -> dict:
    path = Path(path)
    h = HANDLERS.get(path.suffix.lower())
    if h is None:
        return {"file": str(path), "ok": False, "error": f"unsupported type {path.suffix}", "sections": []}
    try:
        secs = h(path)
        return {"file": str(path), "ok": True, "sections": secs,
                "chars": sum(len(s["text"]) for s in secs)}
    except Exception as e:
        return {"file": str(path), "ok": False, "error": f"{type(e).__name__}: {e}", "sections": []}


def render_text(res: dict) -> str:
    chunks = [f"===== {Path(res['file']).name} ====="]
    if not res["ok"]:
        chunks.append(f"[ERROR] {res['error']}")
    for s in res["sections"]:
        tag = " [native fallback]" if s.get("method") == "native-fallback" else ""
        chunks.append(f"\n--- {s['section']}{tag} ---\n{s['text']}")
    return "\n".join(chunks) + "\n"


def main():
    global OCR_LANG
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("files", nargs="+")
    ap.add_argument("-o", "--outdir", help="write <name>.txt (and .json) here instead of stdout")
    ap.add_argument("--json", action="store_true", help="emit structured JSON")
    ap.add_argument("--ocr-lang", default="eng", help="tesseract language(s), e.g. eng+hin")
    a = ap.parse_args()
    OCR_LANG = a.ocr_lang

    results = [extract(f) for f in a.files]
    if a.outdir:
        od = Path(a.outdir)
        od.mkdir(parents=True, exist_ok=True)
        for r in results:
            stem = Path(r["file"]).stem
            (od / f"{stem}.txt").write_text(render_text(r), encoding="utf-8")
            if a.json:
                (od / f"{stem}.json").write_text(json.dumps(r, ensure_ascii=False, indent=2), encoding="utf-8")
            print(f"{'OK ' if r['ok'] else 'ERR'} {r['file']} -> {r.get('chars', 0)} chars", file=sys.stderr)
    elif a.json:
        print(json.dumps(results, ensure_ascii=False, indent=2))
    else:
        for r in results:
            sys.stdout.write(render_text(r))
    sys.exit(0 if all(r["ok"] for r in results) else 1)


if __name__ == "__main__":
    main()
