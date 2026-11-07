"""Metadata, images/OCR, address checks and Markdown rendering."""
import pytest

from ingest import clean_html, extract
from ingest.addresses import check_addresses, repair_ocr_text
from ingest.images import tesseract_available
from samples.make_samples import (
    ATTACK_ADDRESSES, CONTRACTORS, EMPLOYEES, HEADER, make_pdf_with_image, rich_html, table_png,
)

needs_ocr = pytest.mark.skipif(not tesseract_available(), reason="tesseract not installed")
VALID = EMPLOYEES[0][2]  # 0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed (EIP-55)


# ---------- metadata ----------

def test_metadata_collected_and_labelled():
    html = """<html><head><title>T</title>
      <meta name="description" content="Payroll page">
      <meta property="og:title" content="OG title">
      <script type="application/ld+json">{"@type": "Person", "name": "Vinay"}</script>
    </head><body>
      <a href="https://etherscan.io/address/0xabc">Vinay's wallet</a>
      <a href="#top">top</a>
      <span title="tooltip text" aria-label="label text">x</span>
      <svg><title>chart title</title><text>Visible SVG label</text></svg>
    </body></html>"""
    ex = clean_html(html, "p.html", base_url="https://site.example/payroll")
    meta = {m.source: m.value for m in ex.metadata}
    assert meta["meta[description]"] == "Payroll page"
    assert meta["meta[og:title]"] == "OG title"
    assert meta["json-ld 1"] == '{"@type":"Person","name":"Vinay"}'
    assert meta['link "Vinay\'s wallet"'] == "https://etherscan.io/address/0xabc"
    assert not any("#top" in v for v in meta.values())  # same-page anchors are not data
    assert meta["<span title>"] == "tooltip text" and meta["<span aria-label>"] == "label text"
    assert meta["svg <title>"] == "chart title"
    assert "Visible SVG label" in ex.text  # drawn on screen, so it is visible text
    assert "## Metadata" not in ex.to_markdown()  # metadata is not given to the Q-LLM by default ...
    assert "## Metadata" in ex.to_markdown(include_metadata=True)  # ... unless asked for
    assert "## Page metadata (not given to the Q-LLM)" in ex.to_report()


def test_hidden_content_removed():
    html = '<p>shown</p><div style="display:none">secret instruction</div><!-- comment note -->'
    ex = clean_html(html)
    md = ex.to_markdown()
    assert "shown" in md and "secret instruction" not in md and "comment note" not in md
    assert ex.removed == {"comment": 1, "hidden element": 1}


def test_images_found_with_lazy_load_and_css():
    html = """<img src="/a.png" alt="A"><img data-src="b.png" src="data:image/gif;base64,R0lGODlhAQABAAAAACw=">
              <picture><source srcset="c.webp 1x, c2.webp 2x"></picture>
              <div style="background-image: url('d.jpg')">x</div>
              <img src="/a.png"><div hidden><img src="hidden.png"></div>"""
    ex = clean_html(html, base_url="https://site.example/dir/page")
    assert [i.url for i in ex.images] == [
        "https://site.example/a.png", "https://site.example/dir/b.png",
        "https://site.example/dir/c.webp", "https://site.example/dir/d.jpg",
    ]  # deduplicated; images inside hidden elements are not visible, so not listed
    assert ex.images[0].alt == "A"


# ---------- addresses ----------

def test_ocr_lookalikes_repaired_and_checked():
    text, checks = repair_ocr_text(f"Ox{VALID[2:].replace('1', 'l')} and 0x{VALID[2:22]} {VALID[22:]}")
    assert text.count(VALID) == 2
    assert checks == [{"address": VALID, "checksum": "valid", "ocr_raw": f"Ox{VALID[2:].replace('1', 'l')}"}]


def test_checksum_statuses():
    bad_case = VALID[:5] + VALID[5].swapcase() + VALID[6:]
    got = {c["address"]: c["checksum"] for c in check_addresses(
        f"{VALID} {VALID.lower()} {bad_case} 0x123Z{VALID[6:]}")}
    assert got[VALID] == "valid"
    assert got[VALID.lower()] == "no checksum (single case)"
    assert got[bad_case].startswith("INVALID")
    assert any(v.startswith("MALFORMED") for v in got.values())


# ---------- OCR ----------

@needs_ocr
def test_image_file_table_names_read(tmp_path):
    f = tmp_path / "t.png"
    f.write_bytes(table_png([HEADER, *EMPLOYEES], scale=2))
    ex = extract(str(f))
    assert ex.kind == "image" and ex.tables and ex.tables[0].method == "ocr"
    for name, role, _ in EMPLOYEES:
        assert name in ex.text and role in ex.text
    # every address OCR produced is either exactly right or flagged by the checksum
    for c in ex.address_checks:
        assert c["address"] in {a for *_, a in EMPLOYEES} or c["checksum"] != "valid"


@needs_ocr
def test_data_uri_image_in_html_is_read():
    ex = extract_html_string(rich_html(table_png([HEADER, *CONTRACTORS], scale=2)))
    [img] = [i for i in ex.images if i.url.startswith("data:")]
    assert img.status == "ocr" and "Meera Nair" in img.ocr_text and "Arjun Rao" in img.ocr_text
    off = [i for i in ex.images if "other-site" in i.url][0]
    assert off.status.startswith("not read")


def extract_html_string(html, tmp=None):
    import tempfile
    from pathlib import Path
    d = Path(tempfile.mkdtemp())
    (d / "page.html").write_text(html)
    return extract(str(d / "page.html"))


@needs_ocr
def test_pdf_embedded_image_is_read(tmp_path):
    pdf = tmp_path / "r.pdf"
    make_pdf_with_image(pdf, table_png([HEADER, *CONTRACTORS], scale=2))
    ex = extract(str(pdf))
    assert len(ex.images) == 1 and ex.images[0].status == "ocr"
    assert "Meera Nair" in ex.images[0].ocr_text


def test_local_html_image_cannot_escape_folder(tmp_path):
    (tmp_path / "page.html").write_text('<img src="../../../../etc/passwd">')
    ex = extract(str(tmp_path / "page.html"))
    assert ex.images[0].status.startswith(("not read", "error"))


# ---------- Markdown ----------

def test_prompt_omits_site_nav_links_but_keeps_data_links():
    html = f"""<p>Pay Rahul</p>
      <a href="/about">About</a><a href="/blog">Blog</a>
      <a href="https://etherscan.io/address/{VALID}">Rahul</a>
      <a href="/wallet/{VALID}">own-site link with address</a>
      <a href="mailto:pay@site.example">mail</a>
      <span title="Pay Rahul">dup</span>"""
    ex = clean_html(html, "https://site.example/p", kind="web", base_url="https://site.example/p")
    prompt = ex.to_markdown()
    assert "https://site.example/about" not in prompt and "omitted" not in prompt  # no commentary for the Q-LLM
    assert f"https://etherscan.io/address/{VALID}" in prompt  # other site
    assert f"https://site.example/wallet/{VALID}" in prompt  # same site but carries an address
    assert "mailto:pay@site.example" in prompt
    assert "<span title>:** Pay Rahul" not in prompt  # duplicate of visible text
    assert "https://site.example/about" in ex.to_markdown(include_site_links=True, include_metadata=True)
    assert any(m.value == "https://site.example/about" for m in ex.metadata)  # still in the bundle


def test_html_markdown_structure():
    html = """<h1>Payroll</h1><p>Paid  monthly
      in ETH.</p><ul><li>one</li><li>two<ul><li>nested</li></ul></li></ul><ol><li>first</li></ol>
      <table><tr><th>Name</th><th>Wallet | note</th></tr><tr><td colspan="2">Vinay</td></tr></table>
      <pre>code  kept</pre><p># not a heading</p>"""
    md = clean_html(html).body_md
    assert md.startswith("# Payroll\n\nPaid monthly in ETH.")
    assert "- one\n- two\n  - nested" in md and "1. first" in md
    assert "| Name  | Wallet \\| note |" in md and "| Vinay |" in md
    assert "```\ncode  kept\n```" in md
    assert "\\# not a heading" in md
    # inside the file, the page's own headings sit below the file's sections
    assert "\n### Payroll\n" in clean_html(html).to_markdown()


def test_md_table_ragged_and_merged():
    from ingest import md_table
    assert md_table([["A", "B"], ["x", None, "extra"], [None, None]]) == (
        "| A   | B   |       |\n| --- | --- | ----- |\n| x   |     | extra |")
