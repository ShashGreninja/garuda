import pytest

from ingest import extract
from samples.make_samples import (
    EMPLOYEES, HEADER, make_borderless_pdf, make_csv, make_lined_pdf, make_merged_cell_pdf,
)


def all_rows(ex):
    return [row for t in ex.tables for row in t.rows]


def test_lined_pdf_everything_extracted(tmp_path):
    pdf = tmp_path / "employees.pdf"
    make_lined_pdf(pdf)
    ex = extract(str(pdf))
    assert ex.kind == "pdf"
    [table] = ex.tables
    assert table.rows == [HEADER, *EMPLOYEES]  # header kept as data, nothing dropped
    assert table.source == "employees.pdf p1 table 1"
    assert table.method == "pdfplumber/lines"
    for name, role, addr in EMPLOYEES:  # full text is there too
        assert name in ex.text and addr in ex.text


def test_multipage_pdf_every_row_present(tmp_path):
    rows = [[f"Person {i}", "Analyst", f"0x{i:040x}"] for i in range(120)]
    pdf = tmp_path / "long.pdf"
    make_lined_pdf(pdf, rows)
    ex = extract(str(pdf))
    assert len(ex.tables) >= 2  # one per page, each tagged with its page
    got = [r for r in all_rows(ex) if r != HEADER]
    assert got == rows
    assert "--- page 2 ---" in ex.text


def test_borderless_pdf(tmp_path):
    pdf = tmp_path / "borderless.pdf"
    make_borderless_pdf(pdf)
    ex = extract(str(pdf))
    assert ex.tables and ex.tables[0].method == "pdfplumber/text-aligned"
    assert ex.tables[0].rows == [HEADER, *EMPLOYEES]


def test_merged_cell_pdf_is_kept_not_dropped(tmp_path):
    pdf = tmp_path / "merged.pdf"
    make_merged_cell_pdf(pdf)
    ex = extract(str(pdf))
    [table] = ex.tables
    assert table.rows[2][:2] == ["Priya Sharma", "Analyst / see note"]
    assert table.rows[2][2] is None  # the merged slot is marked, not invented
    assert "Analyst / see note" in ex.text


def test_csv(tmp_path):
    f = tmp_path / "employees.csv"
    make_csv(f)
    ex = extract(str(f))
    assert ex.kind == "csv" and ex.tables[0].rows == [HEADER, *EMPLOYEES]


def test_markdown_rendering(tmp_path):
    pdf = tmp_path / "employees.pdf"
    make_lined_pdf(pdf)
    md = extract(str(pdf)).to_markdown()
    assert md.startswith("# employees.pdf\n")
    assert "### Page 1" in md
    assert "| Vinay Kumar  | Associate | 0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed |" in md
    assert md.count("Vinay Kumar") == 1  # table text is not repeated as loose text


def test_bad_inputs(tmp_path):
    bad = tmp_path / "x.pdf"
    bad.write_bytes(b"not a pdf at all")
    with pytest.raises(ValueError, match="cannot open"):
        extract(str(bad))
    with pytest.raises(ValueError, match="unsupported"):
        extract(str(tmp_path / "x.docx"))


def test_text_and_table_in_reading_order(tmp_path):
    from reportlab.lib.pagesizes import A4
    from reportlab.lib.styles import getSampleStyleSheet
    from reportlab.platypus import Paragraph, SimpleDocTemplate, Table
    from samples.make_samples import GRID
    pdf = tmp_path / "doc.pdf"
    st = getSampleStyleSheet()["Normal"]
    SimpleDocTemplate(str(pdf), pagesize=A4).build(
        [Paragraph("Intro paragraph above.", st), Table([HEADER, *EMPLOYEES], style=GRID),
         Paragraph("Footer note below.", st)])
    md = extract(str(pdf)).body_md
    assert md.index("Intro paragraph above.") < md.index("| Name") < md.index("Footer note below.")


def test_garbled_text_detection():
    from ingest.tables import text_needs_ocr
    assert text_needs_ocr("Vinay Kumar Associate 0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed") is None
    assert text_needs_ocr("(cid:12)(cid:44)(cid:3) (cid:9)(cid:71) Name Role Wallet address") .startswith("garbled")
    assert text_needs_ocr("\ue001\ue002\ue003 \ufffd\ufffd Vinay Kumar and more words here").startswith("garbled")
    assert text_needs_ocr("  ") == "no usable text layer"
