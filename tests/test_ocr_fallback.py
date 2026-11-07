"""PDF pages without a usable text layer are read by OCR, including faint scans."""
import io

import pytest

from ingest import extract
from ingest.images import tesseract_available
from samples.make_samples import EMPLOYEES, HEADER, table_png

needs_ocr = pytest.mark.skipif(not tesseract_available(), reason="tesseract not installed")


def _scanned_pdf(path, png: bytes):
    from reportlab.lib.pagesizes import A4
    from reportlab.lib.utils import ImageReader
    from reportlab.pdfgen import canvas

    c = canvas.Canvas(str(path), pagesize=A4)
    img = ImageReader(io.BytesIO(png))
    w, h = img.getSize()
    scale = 500 / w
    c.drawImage(img, 40, 800 - h * scale, width=w * scale, height=h * scale)
    c.save()


def _faint(png: bytes) -> bytes:
    """Grey ink on grey paper with light noise: a poor photocopy."""
    import numpy as np
    from PIL import Image

    a = np.asarray(Image.open(io.BytesIO(png)).convert("L")).astype(float)
    a = 150 + (a / 255) * 75  # contrast squeezed into 150..225
    a += np.random.default_rng(0).normal(0, 3, a.shape)
    buf = io.BytesIO()
    Image.fromarray(a.clip(0, 255).astype("uint8")).save(buf, "PNG")
    return buf.getvalue()


@needs_ocr
@pytest.mark.parametrize("faint", [False, True])
def test_scanned_pdf_page_is_ocred_into_a_table(tmp_path, faint):
    png = table_png([HEADER, *EMPLOYEES], scale=2)
    pdf = tmp_path / "scan.pdf"
    _scanned_pdf(pdf, _faint(png) if faint else png)
    ex = extract(str(pdf))
    assert any("read by OCR (no usable text layer)" in n for n in ex.notes)
    [table] = [t for t in ex.tables if t.method == "ocr"]
    names = [r[0] for r in table.rows]
    for name, *_ in EMPLOYEES:
        assert name in names
    assert "| Name" in ex.to_markdown()
    for c in ex.address_checks:  # misreads are never silently "valid"
        assert c["address"] in {a for *_, a in EMPLOYEES} or c["checksum"] != "valid"


@needs_ocr
def test_force_ocr(tmp_path):
    from samples.make_samples import make_lined_pdf
    pdf = tmp_path / "e.pdf"
    make_lined_pdf(pdf)
    ex = extract(str(pdf), force_ocr=True)
    assert any("OCR forced" in n for n in ex.notes) and ex.tables[0].method == "ocr"
