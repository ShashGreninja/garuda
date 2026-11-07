"""Read text out of images with Tesseract OCR.

Images are decoded with Pillow and re-encoded before OCR, which drops EXIF and
other embedded metadata. They are never shown to a vision-language model: OCR
text goes through the same text pipeline as everything else.

Unclear images (low contrast, faint or noisy scans) get a second pass on an
enhanced copy (autocontrast, sharpen, Otsu binarisation); the reading with the
higher median word confidence wins.

Needs the ``tesseract`` binary (apt install tesseract-ocr tesseract-ocr-hin, or
brew install tesseract plus hin.traineddata).
"""
from __future__ import annotations

import base64
import binascii
import io
import re
import shutil
import statistics
from functools import lru_cache
from pathlib import Path
from urllib.parse import unquote_to_bytes, urlsplit

from PIL import Image, ImageFilter, ImageOps

from .addresses import repair_ocr_text
from .bundle import Extraction, ImageItem, Table, md_table
from .web import IMAGE_POLICY, FetchBlocked, FetchError, FetchPolicy, safe_fetch

Image.MAX_IMAGE_PIXELS = 40_000_000  # refuse decompression bombs
MIN_SIDE = 24  # icons, spacers and tracking pixels carry no text
MAX_DATA_URI_BYTES = 5_000_000
OCR_TIMEOUT_S = 30
# Measured: real text has median word confidence 90+, OCR noise from photos and
# decorative images 20-55. The gate is per image, never per word: a misread
# address has low confidence too and must stay visible so the checksum flags it.
MIN_MEDIAN_CONFIDENCE = 70
ENHANCE_BELOW = 85  # median confidence under which the enhanced second pass is tried
IMAGE_SUFFIXES = {".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".tif", ".tiff"}


class ImageSkipped(Exception):
    """Not an error: the image was deliberately not read (too small, off-site, ...)."""


def tesseract_available() -> bool:
    return shutil.which("tesseract") is not None


@lru_cache(maxsize=1)
def ocr_langs() -> str:
    import pytesseract

    have = set(pytesseract.get_languages(config=""))
    return "+".join(lang for lang in ("eng", "hin") if lang in have) or "eng"


def _prepare(data: bytes) -> Image.Image:
    """Decode, flatten to one RGB frame, re-encode (drops metadata), upscale small images."""
    try:
        img = Image.open(io.BytesIO(data))
        img.seek(0)  # first frame of animations
        img.load()
    except (Image.DecompressionBombError, OSError, SyntaxError, ValueError) as exc:
        raise ValueError(f"cannot decode image ({exc.__class__.__name__})") from None
    if min(img.size) < MIN_SIDE:
        raise ImageSkipped(f"too small ({img.size[0]}x{img.size[1]})")
    img = ImageOps.exif_transpose(img)
    if img.mode in ("RGBA", "LA", "P"):
        img = img.convert("RGBA")
        bg = Image.new("RGBA", img.size, "white")
        img = Image.alpha_composite(bg, img)
    img = img.convert("RGB")
    buf = io.BytesIO()
    img.save(buf, "PNG")  # clean re-encode: pixels only
    img = ImageOps.grayscale(Image.open(io.BytesIO(buf.getvalue())))
    if img.width < 1600:  # measured: small text is read much better at 2x
        img = img.resize((img.width * 2, img.height * 2), Image.LANCZOS)
    return _flatten(img)


def _flatten(img: Image.Image, k: int = 21) -> Image.Image:
    """Even out the paper: divide by a local background estimate, then stretch contrast.

    The background is the local maximum (ink is thinner than ``k`` px, so it
    disappears) smoothed with a median. Grey or unevenly lit paper becomes
    white and faint ink becomes black. Measured on a faint photocopy (grey ink
    on grey paper): Tesseract confidence -1 (nothing read) -> 95; clean pages
    unchanged (95 -> 96).
    """
    import numpy as np

    small = img.resize((max(1, img.width // 4), max(1, img.height // 4)), Image.BOX)  # background is smooth
    kk = max(3, (k // 4) | 1)
    bg = small.filter(ImageFilter.MaxFilter(kk)).filter(ImageFilter.MedianFilter(kk)).resize(img.size, Image.BILINEAR)
    a = np.asarray(img).astype(np.float32)
    b = np.maximum(np.asarray(bg).astype(np.float32), 1)
    return ImageOps.autocontrast(Image.fromarray(np.clip(a / b * 255, 0, 255).astype("uint8")), cutoff=0.5)


def _runs(dark):
    """(row, start, end) of every horizontal run of dark pixels."""
    import numpy as np

    padded = np.pad(dark.astype(np.int8), ((0, 0), (1, 1)))
    ys, xs = np.nonzero(np.diff(padded, axis=1))
    # edges come in (start, end) pairs per row, in order
    return ys[::2], xs[::2], xs[1::2]


def _long_runs(dark):
    """Mask of pixels in horizontal runs much longer than a glyph stroke.

    Table rules run across the whole table; strokes of letters are at most about
    one character tall/wide. The cut-off adapts to the font size: 3x the 95th
    percentile run length (at least 40 px).
    """
    import numpy as np

    ys, starts, ends = _runs(dark)
    out = np.zeros_like(dark)
    if len(ys) == 0:
        return out
    lengths = ends - starts
    cut = max(40.0, 3 * float(np.percentile(lengths, 95)))
    for y, s0, e0 in zip(ys[lengths >= cut], starts[lengths >= cut], ends[lengths >= cut]):
        out[y, s0:e0] = True
    return out


def _remove_rules(img: Image.Image) -> Image.Image:
    """Erase table grid lines: long straight dark runs, horizontal or vertical.

    Measured on the sample tables: with the grid present Tesseract dropped the
    whole name column, or read the rules as "|" glued to the words. Runs are
    judged by length relative to the text's own strokes, not as a share of the
    image, so a table on a full scanned page is cleaned too.
    """
    import numpy as np

    a = np.array(img)
    dark = a < 128

    def bridged(m, axis):  # close 1-2 px breaks (noise, dashed scans) along the line
        out = m.copy()
        for k in (1, 2):
            out |= np.roll(m, k, axis) & np.roll(m, -k, axis)
        return out

    def widened(m, axis):  # also erase the anti-aliased edges next to the line
        out = m.copy()
        for k in (1, 2):
            out |= np.roll(m, k, axis) | np.roll(m, -k, axis)
        return out

    horiz = widened(_long_runs(bridged(dark, 1)), 0)
    vert = widened(_long_runs(bridged(dark, 0).T).T, 1)
    a[horiz | vert] = 255
    return Image.fromarray(a)


def _enhance(img: Image.Image) -> Image.Image:
    """Make faint / low-contrast / noisy text crisp: denoise, then an adaptive threshold.

    The threshold is local (each pixel against its neighbourhood mean), not one
    global value: a grey scan area on a white page would otherwise go all black.
    Ink must be darker than its surroundings by 1.5 standard deviations of that
    difference, which rejects speckle. (Tuned on synthetic faint scans: best of
    median 3/5, blur 0/1/2, k 1/1.5/2.)
    """
    import numpy as np

    x = img.filter(ImageFilter.MedianFilter(3)).filter(ImageFilter.GaussianBlur(1))
    a = np.asarray(x).astype(np.int16)
    local = np.asarray(x.filter(ImageFilter.BoxBlur(max(8, min(x.size) // 60)))).astype(np.int16)
    diff = local - a
    spread = max(4.0, 1.5 * float(np.std(diff)))
    return Image.fromarray(np.where(diff > spread, 0, 255).astype("uint8"))


def _tesseract(img: Image.Image) -> tuple[dict, float]:
    import pytesseract

    d = pytesseract.image_to_data(
        img, lang=ocr_langs(), config="--psm 6",
        output_type=pytesseract.Output.DICT, timeout=OCR_TIMEOUT_S,
    )
    confs = [float(c) for t, c in zip(d["text"], d["conf"]) if t.strip() and float(c) >= 0]
    return d, (statistics.median(confs) if confs else -1.0)


_ADDR_START = re.compile(r"^[0OoQ@D][xX×]")
_HEX40 = re.compile(r"0x[0-9a-fA-F]{40}")
HEX_CONFIG = "--psm 7 -c tessedit_char_whitelist=0123456789abcdefABCDEFx"


def _hex_read(crop: Image.Image) -> str:
    import pytesseract

    try:
        got = pytesseract.image_to_string(crop, lang="eng", config=HEX_CONFIG, timeout=OCR_TIMEOUT_S)
    except RuntimeError:
        return ""
    got = "".join(got.split())
    return got if _HEX40.fullmatch(got) else ""


def _reread_addresses(variants: list[Image.Image], words: list[list]) -> list[list]:
    """Re-read address-shaped words from their own box with a hex-only character set.

    General OCR confuses hex digits with letters and symbols (measured: dotted
    zero -> "Q@", 7 -> "/", 1 -> "l"). An address split into two words by a
    misread space is merged first. The box is read from each image variant
    (cleaned, raw, enhanced; also at 2x): the first reading that passes the
    EIP-55 checksum wins, else the first that is 0x + 40 hex digits. A wrong
    reading almost never passes the checksum, so that check runs again later.
    """
    from eth_utils import is_checksum_address

    out: list[list] = []
    i = 0
    while i < len(words):
        w = words[i]
        merged = None
        if _ADDR_START.match(w[3]):
            n, j = len(w[3]), i
            while n < 40 and j + 1 < len(words) and len(words[j + 1][3]) < 40:
                j += 1
                n += len(words[j][3])
            if 38 <= n <= 46:
                group = words[i:j + 1]
                x0, x1 = group[0][0], group[-1][0] + group[-1][1]
                top = min(g[4] for g in group)
                h = max(g[4] + g[2] for g in group) - top
                pad = max(4, h // 3)
                box = (max(0, x0 - pad), max(0, top - pad), x1 + pad, top + h + pad)
                fallback = ""
                for v in variants:
                    crop = v.crop((box[0], box[1], min(v.width, box[2]), min(v.height, box[3])))
                    for c in (crop, crop.resize((crop.width * 2, crop.height * 2), Image.LANCZOS)):
                        got = _hex_read(c)
                        if got and is_checksum_address(got):
                            fallback = got
                            break
                        fallback = fallback or got
                    else:
                        continue
                    break
                if fallback:
                    merged = [x0, x1 - x0, h, fallback, top]
                    i = j + 1
        if merged:
            out.append(merged)
        else:
            out.append(w)
            i += 1
    return out


class LowConfidence(Exception):
    """OCR produced only noise (photo, illustration, decorative graphic)."""


def ocr_bytes(data: bytes, min_confidence: float = MIN_MEDIAN_CONFIDENCE) -> tuple[str, list[list[str]], list[dict]]:
    """Return (text, rows, address_checks). Raises LowConfidence for images without real text.

    ``rows`` splits each text line into cells at wide gaps. Unambiguous
    look-alike misreads in addresses are repaired (see addresses.py) and every
    address found is checksum-checked.
    """
    img = _prepare(data)
    cleaned = _remove_rules(img)
    d, conf = _tesseract(cleaned)
    enhanced = None
    if conf < ENHANCE_BELOW:
        enhanced = _remove_rules(_enhance(img))
        d2, conf2 = _tesseract(enhanced)
        if conf2 > conf:
            d, conf = d2, conf2
    if conf < 0:
        return "", [], []
    if conf < min_confidence:
        raise LowConfidence(f"no reliable text (median OCR confidence {conf:.0f})")
    lines: dict[tuple, list[list]] = {}
    for i, word in enumerate(d["text"]):
        word = word.strip()
        if word and float(d["conf"][i]) >= 0:
            key = (d["block_num"][i], d["par_num"][i], d["line_num"][i])
            lines.setdefault(key, []).append([d["left"][i], d["width"][i], d["height"][i], word, d["top"][i]])
    variants = [cleaned, img] + ([enhanced] if enhanced is not None else [])
    for key in lines:
        lines[key] = _reread_addresses(variants, sorted(lines[key]))

    text_lines, rows = [], []
    for key in sorted(lines):
        words = sorted(lines[key])
        text_lines.append(" ".join(w[3] for w in words))
        gap = 1.2 * statistics.median(w[2] for w in words)  # a column break is wider than a word space
        cells, cur, prev_end = [], [], None
        for left, width, _h, word, _top in words:
            if prev_end is not None and left - prev_end > gap:
                cells.append(" ".join(cur))
                cur = []
            cur.append(word)
            prev_end = left + width
        cells.append(" ".join(cur))
        rows.append(cells)
    text, checks = repair_ocr_text("\n".join(text_lines))
    rows = [[repair_ocr_text(c)[0] for c in r] for r in rows]
    return text, rows, checks


def _decode_data_uri(uri: str) -> bytes:
    header, _, payload = uri.partition(",")
    if len(payload) > MAX_DATA_URI_BYTES * 4 // 3 + 4:
        raise ImageSkipped("data: URI too large")
    try:
        return base64.b64decode(payload, validate=False) if header.endswith(";base64") else unquote_to_bytes(payload)
    except (binascii.Error, ValueError):
        raise ValueError("malformed data: URI") from None


def load_image(url: str, *, page_host: str | None, local_dir: Path | None,
               allow_offsite: bool, policy: FetchPolicy = IMAGE_POLICY) -> bytes:
    """Fetch image bytes for a URL found in a page, under the same safety rules as the page."""
    if url.startswith("data:"):
        if url.startswith("data:image/svg"):
            raise ImageSkipped("SVG data URI (text already read from inline markup)")
        return _decode_data_uri(url)
    parts = urlsplit(url)
    if parts.path.lower().endswith(".svg"):
        raise ImageSkipped("SVG images are not rasterised (inline SVG text is already read)")
    if parts.scheme in ("http", "https"):
        if page_host is None:
            raise ImageSkipped("remote image referenced from a local file")
        host = (parts.hostname or "").lower()
        if host != page_host and not allow_offsite:
            raise ImageSkipped(f"off-site host {host} (pinned to {page_host})")
        return safe_fetch(url, policy).body  # https-only, SSRF checks, size cap, own host pinned
    if local_dir is not None and not parts.scheme:
        base = local_dir.resolve()
        path = (base / unquote_to_bytes(parts.path).decode(errors="replace")).resolve()
        if not path.is_relative_to(base):
            raise ImageSkipped("path escapes the document's folder")
        if path.stat().st_size > policy.max_bytes:
            raise ImageSkipped("file too large")
        return path.read_bytes()
    raise ImageSkipped(f"unsupported image URL scheme {parts.scheme!r}")


def ocr_images(items: list[ImageItem], *, page_host: str | None, local_dir: Path | None = None,
               allow_offsite: bool = False, max_images: int = 25) -> list[str]:
    """Fill ``ocr_text``/``status`` on each ImageItem in place. Returns notes."""
    if not tesseract_available():
        for it in items:
            it.status = "not read: tesseract is not installed"
        return ["OCR skipped: tesseract binary not found"] if items else []
    done = 0
    for it in items:
        if done >= max_images:
            it.status = f"not read: per-page cap of {max_images} images reached"
            continue
        try:
            data = load_image(it.url, page_host=page_host, local_dir=local_dir, allow_offsite=allow_offsite)
            done += 1
            it.ocr_text, it.ocr_rows, it.address_checks = ocr_bytes(data)
            it.status = "ocr" if it.ocr_text else "no text found"
        except (ImageSkipped, LowConfidence) as exc:
            it.status = f"not read: {exc}"
        except FetchBlocked as exc:
            it.status = f"not read: {exc}"
        except (FetchError, ValueError, OSError, RuntimeError) as exc:
            it.status = f"error: {exc}"
    return []


def extract_image(path: str | Path) -> Extraction:
    """An image file given directly (e.g. a screenshot of a table)."""
    path = Path(path)
    ex = Extraction(kind="image", source=path.name)
    if not tesseract_available():
        raise ValueError("cannot read images: tesseract is not installed")
    data = path.read_bytes()
    if len(data) > IMAGE_POLICY.max_bytes:
        raise ValueError(f"{path.name}: {len(data)} bytes exceeds cap of {IMAGE_POLICY.max_bytes}")
    try:
        ex.text, rows, ex.address_checks = ocr_bytes(data)
    except LowConfidence:  # the user gave us this image explicitly: keep the text, but say so
        ex.text, rows, ex.address_checks = ocr_bytes(data, min_confidence=0)
        ex.notes.append("OCR confidence is low: this image may not contain readable text")
    if sum(len(r) >= 2 for r in rows) >= 2:  # looks tabular
        ex.tables.append(Table(f"{path.name} (OCR)", rows, "ocr"))
        ex.body_md = md_table(rows)
    else:
        ex.body_md = ex.text
    ex.notes.append("text was read by OCR and may contain misread characters (e.g. 0/O, 1/l)")
    return ex
