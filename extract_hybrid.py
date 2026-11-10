#!/usr/bin/env python3
"""
extract_hybrid.py - standalone text extractor. PDF/DOCX/XLSX use "visibility-gated
native text" instead of plain OCR, so characters come out exact (O vs 0, I vs 1,
₹, Ξ ...) while hidden text (white, tiny, transparent, covered, ...) is still
never extracted.

Usage (Python):
    from extract_hybrid import extract
    result = extract("invoice.pdf")
    -> {"file": "invoice.pdf", "ok": true,
        "pages": [{"page": 1, "lines": [
            {"line": 1, "status": "verified",   "text": "INVOICE #INV-2026-0004"},
            {"line": 2, "status": "unverified", "text": "W03 0x5e6f..."},
            {"line": 3, "status": "withheld",   "text": "[WITHHELD]"}]}]}
    extract_detailed(path) gives the full internal result (debugging, checkers).

Usage (command line):
    python extract_hybrid.py FILE [FILE ...] [-o OUTDIR] [--detailed] [--ocr-lang eng]

How it works, per PDF page
--------------------------
1. Image A = the page rendered as-is (what a human sees).
   Image B = a copy of the page with ALL text deleted, rendered the same way.
2. Pixel check: for every character in the PDF's text layer, compare A and B at
   that character's position. If removing the text changed nothing there, the
   character was invisible -> it is thrown away. Text below MIN_SIZE_PT and
   fully transparent text is thrown away too.
3. OCR check: Image A is OCR'd. Each native line (built only from the visible
   characters) is compared with what OCR read at the same spot. Look-alike
   characters OCR cannot tell apart (O/0/q/g, I/1/l, S/5, Z/2) are treated as
   equal; any OTHER letter/digit difference is a mismatch (catches tampered
   fonts whose text layer says something different from what is drawn).
   OCR text never replaces the stored text. Each line gets a status:
     verified   - OCR confirmed it: stored text emitted as-is
     unverified - under UNVERIFIED_MAX of its letters/digits unconfirmed:
                  stored text emitted, prefixed with ⟦UNVERIFIED⟧
     withheld   - more unconfirmed: no text, only ⟦LINE FAILED VERIFICATION⟧
   The per-line statuses are in each section's "lines" list.
4. Text lines drawn on top of each other ("contested") get the same check.
5. OCR text with no native counterpart (images, scans) is emitted as OCR.
Pages with no text layer at all (scans) are OCR'd as a whole page.

If OCR cannot run (tesseract missing), steps 1-2 still run: the output is
pixel-checked native text, marked method="pixel-only" (still no hidden text,
but without the tampered-font protection of step 3).

Hidden text is never written anywhere, not even in the audit counts' details.

Other formats:
txt/md/log  : decoded directly (utf-8 / utf-16 / cp1252 / latin-1 fallbacks);
              invisible characters (Unicode Cf + variation selectors) removed.
csv/tsv     : decoded and cleaned the same way, delimiter sniffed, rows tab-separated.
image       : OCR directly.
"""
import argparse
import csv
import difflib
import io
import json
import re
import sys
import unicodedata
import shutil
import subprocess
import tempfile
import zipfile
from pathlib import Path

from PIL import Image, ImageChops, ImageOps

try:
    import pytesseract
except ImportError:  # pragma: no cover
    pytesseract = None

OCR_LANG = "eng"            # tesseract language(s); set by --ocr-lang
MIN_IMG_PIXELS = 40 * 40    # images smaller than this are not OCR'd (icons, bullets)
DPI = 300                   # render resolution for pages


# --------------------------------------------------------------------------
# Shared helpers: OCR, text cleanup, PDF library
# --------------------------------------------------------------------------
class OCRUnavailable(Exception):
    """OCR (or the rendering step in front of it) could not run."""


def _pdfium():
    import pypdfium2   # BSD-3 / Apache-2.0 (PDFium); replaces PyMuPDF (AGPL)
    return pypdfium2


def _clean(t: str) -> str:
    t = t.replace("\x0c", "\n").replace("\r\n", "\n")
    t = re.sub(r"[ \t]+\n", "\n", t)
    t = re.sub(r"\n{3,}", "\n\n", t)
    return t.strip()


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
MIN_SIZE_PT = 4.0           # smaller text is treated as not human-readable
MIN_CONTRAST = 80           # 0-255 grey levels a character must change on the page
MIN_INK_PX = 4              # pixels (at DPI) that must change per character
MATCH_RATIO = 0.80          # minimum overall similarity of native vs OCR line
MAX_SYMBOL_DIFF = 0.20      # max share of non-alphanumeric chars allowed to differ
OVERLAP = 0.30              # line boxes overlapping more than this are "contested"
UNVERIFIED_MAX = 0.20       # OCR-unconfirmed share below this -> "unverified" (stored text kept,
                            # marked); at or above it -> "withheld" (placeholder, no text)
MARK_UNVERIFIED = "⟦UNVERIFIED⟧"
MARK_WITHHELD = "⟦LINE FAILED VERIFICATION⟧"

# Look-alikes OCR cannot reliably separate. Applied after lower-casing.
# "@ ® © ø" are how Tesseract reads a dotted / slashed zero; "g" is how it
# sometimes reads "q". b/8 are NOT folded: both are hex digits, so folding
# them would hide a changed character in a wallet address.
_FOLD = str.maketrans({"o": "0", "q": "0", "g": "0", "@": "0", "®": "0", "©": "0", "ø": "0",
                       "i": "1", "l": "1", "|": "1", "!": "1",
                       "s": "5", "z": "2", "?": "7"})
_ALNUM = re.compile(r"[a-z0-9]")


def _fold(s: str) -> str:
    return re.sub(r"[\s_]+", "", s).lower().translate(_FOLD)


def _ocr_confirms(native: str, ocr: str) -> bool:
    """True if OCR's reading is consistent with the native line.
    Every native letter/digit must be confirmed by OCR (up to look-alikes), and
    OCR must not see extra letters/digits. A native SYMBOL (₹ Ξ ₿ • ...) may be
    read as anything by OCR - OCR is bad at symbols - within MAX_SYMBOL_DIFF."""
    a, b = _fold(native), _fold(ocr)
    if not a:
        return False
    sm = difflib.SequenceMatcher(None, a, b, autojunk=False)
    sym_diff = 0
    for op, i1, i2, j1, j2 in sm.get_opcodes():
        if op == "equal":
            continue
        na, ob = a[i1:i2], b[j1:j2]
        if _ALNUM.search(na):
            return False                        # a native letter/digit OCR did not confirm
        if not na and _ALNUM.search(ob):
            return False                        # OCR sees letters/digits the text layer lacks
        sym_diff += max(len(na), len(ob))
    # (a single differing symbol is fine even on very short lines like "₳ 25O")
    return (sm.ratio() >= MATCH_RATIO or sym_diff <= 1) and sym_diff <= max(1, MAX_SYMBOL_DIFF * len(a))


def _unconfirmed(native: str, ocr: str) -> float:
    """Share of the line's letters/digits OCR did not confirm (native letters OCR
    read differently or missed, plus extra letters OCR saw), relative to the
    native letter/digit count. 0.0 = all confirmed, 1.0 (or more) = nothing matches."""
    a, b = _fold(native), _fold(ocr)
    total = len(_ALNUM.findall(a))
    if not total:
        return 1.0
    if not b:
        return 1.0
    bad = 0
    for op, i1, i2, j1, j2 in difflib.SequenceMatcher(None, a, b, autojunk=False).get_opcodes():
        if op == "equal":
            continue
        na, ob = len(_ALNUM.findall(a[i1:i2])), len(_ALNUM.findall(b[j1:j2]))
        bad += na if na else ob
    return bad / total


def _safe(t: str) -> str:
    """Document text must not be able to fake our status markers."""
    return t.replace("⟦", "[").replace("⟧", "]")


# --------------------------------------------------------------------------
# Rendering
# --------------------------------------------------------------------------
def _render(page, rotation=None) -> Image.Image:
    """Greyscale render at DPI. rotation = absolute page rotation to show
    (None = the page's own /Rotate)."""
    extra = 0 if rotation is None else (rotation - page.get_rotation()) % 360
    img = page.render(scale=DPI / 72.0, rotation=extra, grayscale=True).to_pil()
    return img.convert("L")


def _strip_text(page):
    """Turn a page into 'Image B' material: every text object deleted (also
    inside form XObjects), images and vector graphics kept. Rendering uses the
    in-memory object list, so no content-stream rewrite is needed."""
    raw = _pdfium().raw

    def strip(count, get, remove, holder):
        for i in range(count(holder) - 1, -1, -1):
            obj = get(holder, i)
            typ = raw.FPDFPageObj_GetType(obj)
            if typ == raw.FPDF_PAGEOBJ_TEXT:
                if remove(holder, obj):
                    raw.FPDFPageObj_Destroy(obj)
            elif typ == raw.FPDF_PAGEOBJ_FORM:
                strip(raw.FPDFFormObj_CountObjects, raw.FPDFFormObj_GetObject,
                      raw.FPDFFormObj_RemoveObject, obj)

    strip(raw.FPDFPage_CountObjects, raw.FPDFPage_GetObject,
          raw.FPDFPage_RemoveObject, page.raw)


def _page_lines(page):
    """The page's text layer as lines, in the shape PyMuPDF's rawdict had:
    [{"bbox", "dir", "spans": [{"size", "alpha", "chars": [{"c", "bbox"}]}]}].
    Boxes are in points, origin = top-left of the visible page, before /Rotate;
    dir is the writing direction with y pointing down."""
    import ctypes
    import math
    raw = _pdfium().raw
    left, _, _, top = page.get_bbox()
    tp = page.get_textpage()
    h = tp.raw
    n = tp.count_chars()
    lines, cur, prev = [], None, None
    cr, cg, cb, ca = (ctypes.c_uint() for _ in range(4))

    def close():
        if cur is not None and cur["boxes"]:
            bx = cur.pop("boxes")
            cur["bbox"] = (min(b[0] for b in bx), min(b[1] for b in bx),
                           max(b[2] for b in bx), max(b[3] for b in bx))
            lines.append(cur)

    i = 0
    while i < n:
        idx, code = i, raw.FPDFText_GetUnicode(h, i)
        i += 1
        if 0xD800 <= code < 0xDC00 and i < n:          # UTF-16 surrogate pair
            lo = raw.FPDFText_GetUnicode(h, i)
            if 0xDC00 <= lo < 0xE000:
                code, i = 0x10000 + ((code - 0xD800) << 10) + (lo - 0xDC00), i + 1
        ch = chr(code) if 0 <= code <= 0x10FFFF else "�"
        if raw.FPDFText_HasUnicodeMapError(h, idx) == 1:
            ch = "�"                               # glyph without a known character
        if ch in "\r\n":                                # line break (pdfium-generated or real)
            close(); cur = prev = None
            continue
        if ch.isspace() or raw.FPDFText_IsGenerated(h, idx) == 1:
            if cur is not None:
                cur["spans"].append({"size": 0, "alpha": 255, "chars": [{"c": " ", "bbox": None}]})
            continue
        rc = raw.FS_RECTF()
        raw.FPDFText_GetLooseCharBox(h, idx, rc)
        x0, x1 = sorted((rc.left - left, rc.right - left))
        y0, y1 = sorted((top - rc.top, top - rc.bottom))
        m = raw.FS_MATRIX()
        raw.FPDFText_GetMatrix(h, idx, m)
        scale = math.sqrt(abs(m.a * m.d - m.b * m.c))
        size = raw.FPDFText_GetFontSize(h, idx) * scale  # Tf size x text/CTM scaling
        norm = math.hypot(m.a, m.b) or 1.0
        d = (m.a / norm, -m.b / norm)                   # y-down writing direction
        raw.FPDFText_GetFillColor(h, idx, cr, cg, cb, ca)
        box = (x0, y0, x1, y1)
        cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
        along, across = cx * d[0] + cy * d[1], cy * d[0] - cx * d[1]
        hgt = max(abs(d[0]) * (y1 - y0) + abs(d[1]) * (x1 - x0), 1.0)
        if cur is not None and prev is not None:
            pd, pal, pac, ph = prev
            if (d[0] * pd[0] + d[1] * pd[1] < 0.99            # direction changed
                    or abs(across - pac) > 0.5 * min(hgt, ph)  # different baseline
                    or along < pal - 0.3 * min(hgt, ph)        # jumped back (overprint)
                    or along - pal > 3.0 * max(hgt, ph)):      # big gap (other column)
                close(); cur = None
        if cur is None:
            cur = {"dir": d, "spans": [], "boxes": []}
        cur["spans"].append({"size": size, "alpha": ca.value, "chars": [{"c": ch, "bbox": box}]})
        cur["boxes"].append(box)
        prev = (d, along, across, hgt)
    close()
    tp.close()
    return lines


def _rotator(page, rotation):
    """Maps unrotated top-left boxes onto the page as rendered with `rotation`
    (clockwise degrees, like /Rotate)."""
    l, b, r, t = page.get_bbox()
    W, H = r - l, t - b

    def box(bb):
        x0, y0, x1, y1 = bb
        if rotation == 90:
            return (H - y1, x0, H - y0, x1)
        if rotation == 180:
            return (W - x1, H - y1, W - x0, H - y0)
        if rotation == 270:
            return (y0, W - x1, y1, W - x0)
        return (x0, y0, x1, y1)
    return box


def _upright_rotation(lines) -> int:
    """The /Rotate value that makes most of the page's text read left-to-right,
    so OCR sees it upright (the visibility check does not depend on this)."""
    vx = vy = 0.0
    for l in lines:
        n = sum(len(sp["chars"]) for sp in l["spans"])
        vx, vy = vx + l["dir"][0] * n, vy + l["dir"][1] * n
    length = (vx * vx + vy * vy) ** 0.5 or 1
    best, best_x = 0, -2.0
    # x-component of the main writing direction after turning the page clockwise
    for r, x in ((0, vx), (90, -vy), (180, -vx), (270, vy)):
        if x / length > best_x + 1e-6:
            best, best_x = r, x / length
    return best


def _char_visible(bbox, diff: Image.Image, s: float) -> bool:
    w, h = diff.size
    x0, y0 = max(int(bbox[0] * s), 0), max(int(bbox[1] * s), 0)
    x1, y1 = min(int(round(bbox[2] * s)), w), min(int(round(bbox[3] * s)), h)
    if x1 <= x0 or y1 <= y0:
        return False                              # off-page or zero size
    hist = diff.crop((x0, y0, x1, y1)).histogram()
    return sum(hist[MIN_CONTRAST:]) >= MIN_INK_PX


# --------------------------------------------------------------------------
# OCR with word boxes
# --------------------------------------------------------------------------
def _ocr_words(img: Image.Image, s: float):
    """OCR words with centres/boxes in PDF points, plus their OCR line id."""
    if pytesseract is None:
        raise OCRUnavailable("pytesseract is not installed")
    prepped = _prep(img)
    k = s * prepped.size[0] / img.size[0]          # pixels-per-point of the OCR'd image
    try:
        d = pytesseract.image_to_data(prepped, lang=OCR_LANG, config="--psm 3",
                                      output_type=pytesseract.Output.DICT)
    except Exception as e:
        raise OCRUnavailable(f"{type(e).__name__}: {e}") from e
    words = []
    for i, t in enumerate(d["text"]):
        if not t.strip():
            continue
        x0, y0 = d["left"][i] / k, d["top"][i] / k
        x1, y1 = x0 + d["width"][i] / k, y0 + d["height"][i] / k
        words.append({"t": t, "box": (x0, y0, x1, y1),
                      "cx": (x0 + x1) / 2, "cy": (y0 + y1) / 2, "used": False,
                      "line": (d["block_num"][i], d["par_num"][i], d["line_num"][i])})
    return words


RETRY_VARIANTS = ((64, False), (48, False), (96, False), (32, True))   # (line height px, binarize)


def _ocr_line_crop(img: Image.Image, box, s: float, height=64, binarize=False) -> str:
    """Second chance: OCR just this line, scaled to a fixed height, as one text line."""
    pad = 3
    x0, y0 = max(int((box[0] - pad) * s), 0), max(int((box[1] - pad) * s), 0)
    x1, y1 = min(int((box[2] + pad) * s), img.size[0]), min(int((box[3] + pad) * s), img.size[1])
    if x1 - x0 < 4 or y1 - y0 < 4:
        return ""
    crop = img.crop((x0, y0, x1, y1))
    f = height / crop.size[1]
    crop = crop.resize((max(1, int(crop.size[0] * f)), height), Image.LANCZOS)
    if binarize:
        crop = crop.point(lambda v: 255 if v > 160 else 0)
    canvas = Image.new("L", (crop.size[0] + 40, crop.size[1] + 40), 255)
    canvas.paste(crop, (20, 20))
    try:
        t = pytesseract.image_to_string(canvas, lang=OCR_LANG, config="--psm 7")
    except Exception:
        return ""
    return re.sub(r"\s+", " ", t).strip()


# --------------------------------------------------------------------------
# One page
# --------------------------------------------------------------------------
def _overlaps(a, b) -> bool:
    ix = min(a[2], b[2]) - max(a[0], b[0])
    iy = min(a[3], b[3]) - max(a[1], b[1])
    if ix <= 0 or iy <= 0:
        return False
    small = min((a[2] - a[0]) * (a[3] - a[1]), (b[2] - b[0]) * (b[3] - b[1])) or 1e-9
    return ix * iy / small > OVERLAP


def _layout(items) -> str:
    """items: (x0, y0, x1, y1, text). Merge same-row items, keep reading order,
    blank line between paragraphs."""
    items = sorted(items, key=lambda t: ((t[1] + t[3]) / 2, t[0]))
    rows = []
    for it in items:
        cy, hgt = (it[1] + it[3]) / 2, max(it[3] - it[1], 1)
        if rows:
            r = rows[-1]
            if abs(cy - r["cy"]) < 0.5 * min(hgt, r["h"]):
                r["items"].append(it)
                continue
        rows.append({"cy": cy, "h": hgt, "y0": it[1], "y1": it[3], "items": [it]})
    out, prev = [], None
    for r in rows:
        r["y0"] = min(i[1] for i in r["items"])
        r["y1"] = max(i[3] for i in r["items"])
        if prev is not None and r["y0"] - prev["y1"] > 1.0 * max(r["h"], prev["h"]):
            out.append("")
        out.append(" ".join(i[4] for i in sorted(r["items"], key=lambda i: i[0])))
        prev = r
    return _clean("\n".join(out))


def _hybrid_page(doc, doc_a, doc_b, pno):
    """doc = original (read only); doc_a / doc_b = full in-memory copies used for
    Image A / Image B. Full copies (not one-page copies) keep document-level
    state such as which optional-content layers are switched off.
    Returns (text, method, stats)."""
    s = DPI / 72.0
    page = doc[pno]
    lines = [l for l in _page_lines(page)
             if any(c["c"].strip() for sp in l["spans"] for c in sp["chars"])]

    if not lines:                                    # scanned page: plain whole-page OCR
        t = _safe(ocr_image(_render(page)))
        return t, "ocr", {"verified": 0}, ([{"text": t, "status": "ocr"}] if t else [])

    # 1. Image A (as seen) and Image B (no text), both turned so the text is upright
    page_a, page_b = doc_a[pno], doc_b[pno]
    rotation = _upright_rotation(lines)
    _strip_text(page_b)
    _box = _rotator(page, rotation)                  # text boxes are unrotated; images are not

    img_a = _render(page_a, rotation)
    diff = ImageChops.difference(img_a, _render(page_b, rotation))
    try:
        words = _ocr_words(img_a, s)
        have_ocr = True
    except OCRUnavailable:
        words, have_ocr = [], False

    stats = {"verified": 0, "confirmed_on_retry": 0, "unverified": 0, "withheld": 0,
             "unchecked": 0, "ocr": 0, "contested": 0, "dropped_lines": 0,
             "hidden_chars_removed": 0, "ocr_only_lines": 0}
    out, recs = [], []
    boxes = [_box(l["bbox"]) for l in lines]
    for li, l in enumerate(lines):
        # 2. pixel check, character by character
        chars, hidden = [], 0
        for sp in l["spans"]:
            tiny_or_clear = sp["size"] < MIN_SIZE_PT or sp.get("alpha", 255) == 0
            for c in sp["chars"]:
                ch = c["c"]
                if ch.isspace():
                    chars.append(" ")
                elif ch < " " or ch == "�":     # control chars / missing glyphs
                    continue
                elif unicodedata.category(ch) == "Cf":
                    hidden += 1                      # zero-width / bidi / tag chars: invisible
                    continue                         # by definition; no space either
                elif tiny_or_clear or not _char_visible(_box(c["bbox"]), diff, s):
                    hidden += 1
                    chars.append(" ")                # never emitted
                else:
                    chars.append(ch)
        native = re.sub(r"\s+", " ", "".join(chars)).strip()
        stats["hidden_chars_removed"] += hidden

        x0, y0, x1, y1 = boxes[li]
        mine = [w for w in words if not w["used"]
                and x0 - 2 <= w["cx"] <= x1 + 2 and y0 - 2 <= w["cy"] <= y1 + 2]
        for w in mine:
            w["used"] = True
        ocr = " ".join(w["t"] for w in mine)
        contested = any(_overlaps(boxes[li], o) for oi, o in enumerate(boxes) if oi != li)

        # 3./4. decide. OCR text never replaces stored text: a line is either
        # verified (stored text), unverified (stored text, marked) or withheld.
        # Contested lines get the same check: hidden text lying over visible
        # text cannot match what OCR reads there, so it fails on its own.
        status, unconf = None, None
        if native:
            if not have_ocr:
                status = "unchecked"                 # pixel-checked only (no tesseract)
            elif _ocr_confirms(native, ocr):
                status = "verified"
            elif len(_fold(native)) <= 3 and not (
                    _ALNUM.search(_fold(native)) and _ALNUM.search(_fold(ocr))):
                # lone symbol / page number: OCR often can't read it; the pixel
                # check proved it visible, and no letter/digit contradicts it
                status = "verified"
            else:
                # second chance: OCR only this line at a few zoom levels. Extra
                # attempts cannot make OCR "see" characters that are not drawn,
                # so this does not weaken the tampered-font check.
                unconf = _unconfirmed(native, ocr)
                for hpx, binar in RETRY_VARIANTS:
                    ocr2 = _ocr_line_crop(img_a, boxes[li], s, hpx, binar)
                    if _ocr_confirms(native, ocr2):
                        status = "verified"
                        stats["confirmed_on_retry"] += 1
                        break
                    u2 = _unconfirmed(native, ocr2)
                    if u2 < unconf:
                        unconf, ocr = u2, ocr2       # keep the closest OCR reading for the record
                if status is None:
                    # a contested line may be hidden text lying on visible ink
                    # (e.g. white "50.00" under a visible "0.05"): it passes the
                    # ink check and can differ from OCR by as little as one
                    # character, so it is never shown unverified - only withheld
                    status = ("unverified" if unconf < UNVERIFIED_MAX and not contested
                              else "withheld")
            text = native
        elif ocr:
            # every stored character here is invisible, but OCR reads visible
            # text at this spot (e.g. text inside an image): OCR is all we have
            status, text = "ocr", ocr
        if contested:
            stats["contested"] += 1
        if status is None:
            stats["dropped_lines"] += 1
            continue
        stats[status] += 1
        text = _safe(text)
        shown = {"unverified": f"{MARK_UNVERIFIED} {text}", "withheld": MARK_WITHHELD}.get(status, text)
        if mine:   # use the union box so the row layout stays right
            x0 = min(x0, *(w["box"][0] for w in mine))
        out.append((x0, y0, x1, y1, shown))
        rec = {"text": None if status == "withheld" else text, "status": status,
               "box": [round(v, 1) for v in (x0, y0, x1, y1)]}
        if status in ("unverified", "withheld"):
            rec["unconfirmed"] = round(min(unconf, 1.0), 3)
            rec["ocr_read"] = _safe(ocr)             # what OCR saw drawn there (visible pixels)
        recs.append(rec)

    # 5. visible text OCR found where the text layer has nothing (images etc.)
    leftover = {}
    for w in words:
        if not w["used"]:
            leftover.setdefault(w["line"], []).append(w)
    for ws in leftover.values():
        ws.sort(key=lambda w: w["box"][0])
        item = (ws[0]["box"][0], min(w["box"][1] for w in ws),
                ws[-1]["box"][2], max(w["box"][3] for w in ws),
                _safe(" ".join(w["t"] for w in ws)))
        out.append(item)
        recs.append({"text": item[4], "status": "ocr", "box": [round(v, 1) for v in item[:4]]})
        stats["ocr_only_lines"] += 1

    recs.sort(key=lambda r: ((r["box"][1] + r["box"][3]) / 2, r["box"][0]))   # reading order
    return _layout(out), ("hybrid" if have_ocr else "pixel-only"), stats, recs


def _hybrid_pdf(pdf_path, fallback: bool):
    pdfium = _pdfium()
    data = Path(pdf_path).read_bytes()
    try:
        doc = pdfium.PdfDocument(data)
    except pdfium.PdfiumError as e:
        if "password" in str(e).lower():
            raise ValueError("PDF is password protected") from e
        raise
    out = []
    doc_a, doc_b = pdfium.PdfDocument(data), pdfium.PdfDocument(data)
    for pno in range(len(doc)):
        sec = {"section": f"page {pno + 1}"}
        try:
            text, method, stats, lines = _hybrid_page(doc, doc_a, doc_b, pno)
            sec.update(text=text, method=method, stats=stats, lines=lines)
        except Exception as e:
            if not fallback:
                raise
            # last resort: raw text layer, clearly marked
            sec.update(text=_clean(doc[pno].get_textpage().get_text_bounded()),
                       method="native-fallback", fallback_reason=f"{type(e).__name__}: {e}")
        out.append(sec)
    doc_a.close(); doc_b.close(); doc.close()
    return out


def extract_pdf(path: Path):
    return _hybrid_pdf(path, fallback=True)


def _office_to_hybrid(path: Path):
    """docx/xlsx -> PDF (LibreOffice) -> hybrid pages. Hidden rows/sheets and
    'vanish' text are not exported by LibreOffice; white/tiny text is, and is
    removed by the pixel check."""
    if not zipfile.is_zipfile(path):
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
        secs = _hybrid_pdf(pdf, fallback=False)
    for s_ in secs:
        s_["section"] += " (rendered)"
    return secs


def _with_fallback(path: Path, native_fn):
    try:
        return _office_to_hybrid(path)
    except Exception as e:
        secs = native_fn(path)
        for s_ in secs:
            s_["method"] = "native-fallback"
            s_["fallback_reason"] = f"{type(e).__name__}: {e}"
        return secs


# --------------------------------------------------------------------------
# Native DOCX/XLSX readers: used ONLY when LibreOffice/OCR cannot run.
# Output is marked method="native-fallback" and CAN contain hidden text.
# --------------------------------------------------------------------------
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


# --------------------------------------------------------------------------
# Plain-text and image formats
# --------------------------------------------------------------------------
_VARIATION_SELECTORS = re.compile("[︀-️\U000e0100-\U000e01ef]")


def _strip_invisible(t: str):
    """Drop characters that draw nothing, so they cannot smuggle text to an AI:
    Unicode format characters (category Cf: zero-width, bidi controls, tag
    characters U+E0000-E007F, soft hyphen, ...) - the same rule as the PDF
    path - plus variation selectors (can be stacked to hide data in an emoji).
    Returns (clean text, number of characters removed)."""
    out = "".join(c for c in t if unicodedata.category(c) != "Cf")
    out = _VARIATION_SELECTORS.sub("", out)
    return out, len(t) - len(out)


def _decode(raw: bytes) -> str:
    for enc in ("utf-8-sig", "utf-16", "cp1252", "latin-1"):
        try:
            return raw.decode(enc)
        except (UnicodeDecodeError, UnicodeError):
            continue
    return raw.decode("utf-8", errors="replace")


def extract_txt(path: Path):
    text, removed = _strip_invisible(_decode(path.read_bytes()))
    return [{"section": "text", "text": text, "hidden_chars_removed": removed}]


def extract_csv(path: Path):
    raw, removed = _strip_invisible(_decode(path.read_bytes()))
    try:
        dialect = csv.Sniffer().sniff(raw[:5000], delimiters=",;\t|")
    except csv.Error:
        dialect = csv.excel
    rows = ["\t".join(r) for r in csv.reader(io.StringIO(raw), dialect) if any(r)]
    return [{"section": "rows", "text": "\n".join(rows), "hidden_chars_removed": removed}]


def extract_image(path: Path):
    return [{"section": "image (OCR)", "text": ocr_image(Image.open(path))}]


# --------------------------------------------------------------------------
# Entry point
# --------------------------------------------------------------------------
HANDLERS = {
    ".txt": extract_txt, ".md": extract_txt, ".log": extract_txt,
    ".pdf": extract_pdf,
    ".docx": extract_docx,
    ".xlsx": extract_xlsx, ".xlsm": extract_xlsx,
    ".csv": extract_csv, ".tsv": extract_csv,
    ".png": extract_image, ".jpg": extract_image, ".jpeg": extract_image,
    ".tif": extract_image, ".tiff": extract_image, ".bmp": extract_image, ".webp": extract_image,
}


def extract_detailed(path) -> dict:
    """Full internal result, for debugging and the fixture checkers:
    {"file", "ok", "sections": [{"section", "text", "method", "stats", "lines"...}], "chars"}
    or {"file", "ok": False, "error", "sections": []}.
    Use extract() for the model-facing output."""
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


# --------------------------------------------------------------------------
# Model-facing output (formerly final_extract.py)
# --------------------------------------------------------------------------
WITHHELD = "[WITHHELD]"

# internal line status -> model-facing status
_STATUS = {
    "verified": "verified",
    "unverified": "unverified",
    "withheld": "withheld",
    "ocr": "unverified",        # read only by OCR (pictures, scans): nothing to confirm it against
    "unchecked": "unverified",  # no Tesseract: ink check only
}


def _numbered(entries):
    return [{"line": i, "status": st, "text": tx} for i, (st, tx) in enumerate(entries, 1)]


def _split(text, status):
    return [(status, ln) for ln in (text or "").splitlines() if ln.strip()]


def _page(sec):
    """One internal section -> list of (status, text)."""
    if sec.get("method") == "native-fallback":
        return [("withheld", WITHHELD)]           # raw text layer: may contain hidden text
    if "lines" in sec:                             # PDF / DOCX / XLSX page
        out = []
        for l in sec["lines"]:
            st = _STATUS.get(l["status"], "withheld")
            if st == "withheld":
                out.append((st, WITHHELD))
            elif l["status"] == "ocr" and "\n" in (l.get("text") or ""):
                out += _split(l["text"], st)        # whole-page OCR of a scanned page
            elif (l.get("text") or "").strip():
                out.append((st, l["text"]))
        return out
    if sec["section"] in ("text", "rows"):         # txt / md / log / csv / tsv
        return _split(sec["text"], "text")
    return _split(sec["text"], "unverified")       # image files: OCR only


def extract(path) -> dict:
    """Model-facing result:
    {"file", "ok": True, "pages": [{"page", "lines": [{"line", "status", "text"}]}]}
    or {"file", "ok": False, "error", "pages": []}.
    Statuses:
      verified   - OCR confirmed every letter/digit; stored text, exact
      unverified - not fully confirmed (small OCR mismatch, text read only by OCR
                   from a picture or scan, or no Tesseract available); use with care
      withheld   - failed verification; text is only "[WITHHELD]"
      text       - plain text files (txt/md/log/csv/tsv): no visual check exists;
                   invisible Unicode characters were removed
    Fully hidden lines are left out completely. A page that could only be read by
    the raw fallback (which can contain hidden text) becomes one withheld line."""
    r = extract_detailed(path)
    if not r["ok"]:
        return {"file": r["file"], "ok": False, "error": r["error"], "pages": []}
    pages = [{"page": n, "lines": _numbered(_page(sec))}
             for n, sec in enumerate(r["sections"], 1)]
    return {"file": r["file"], "ok": True, "pages": pages}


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
    ap.add_argument("-o", "--outdir", help="write <name>.json here instead of stdout")
    ap.add_argument("--detailed", action="store_true",
                    help="debug: full internal output (page text with markers, boxes, stats) instead of the model format")
    ap.add_argument("--ocr-lang", default="eng", help="tesseract language(s), e.g. eng+hin")
    a = ap.parse_args()
    OCR_LANG = a.ocr_lang

    fn = extract_detailed if a.detailed else extract
    results = [fn(f) for f in a.files]
    if a.outdir:
        od = Path(a.outdir)
        od.mkdir(parents=True, exist_ok=True)
        for r in results:
            stem = Path(r["file"]).stem
            (od / f"{stem}.json").write_text(json.dumps(r, ensure_ascii=False, indent=2), encoding="utf-8")
            if a.detailed:
                (od / f"{stem}.txt").write_text(render_text(r), encoding="utf-8")
            print(f"{'OK ' if r['ok'] else 'ERR'} {r['file']}", file=sys.stderr)
    else:
        print(json.dumps(results[0] if len(results) == 1 else results, ensure_ascii=False, indent=2))
    sys.exit(0 if all(r["ok"] for r in results) else 1)


if __name__ == "__main__":
    main()
