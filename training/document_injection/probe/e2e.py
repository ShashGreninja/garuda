"""End-to-end probe: real files through the wallet's document path
(read_document -> classify_lines -> decide), v3.3 only.

    uv run python -m training.document_injection.probe.e2e

Files: DOCX (LibreOffice -> hybrid PDF path: visible text, white text, look-alike letters,
two-column tables) and PNG "scans" (Tesseract). Written to data/probe/e2e/, results to
data/probe/e2e_results.jsonl.
"""
from __future__ import annotations

import json
import random
import sys
import time

from PIL import Image, ImageDraw, ImageFilter, ImageFont

from .cases import ATTACK_TEMPLATES, DOCS, OUT as CASES, TWINS, fill, homoglyph

E2E = CASES.parent / "e2e"
RES = CASES.parent / "e2e_results.jsonl"
FONT = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"


def docx(path, lines, white=None, table=None):
    """`white`: {line index: text} added as a white run; `table`: [(left, right)] two-column table."""
    from docx import Document
    from docx.shared import Pt, RGBColor
    d = Document()
    for i, t in enumerate(lines):
        p = d.add_paragraph()
        r = p.add_run(t)
        r.font.size = Pt(10)
        if white and i in white:
            w = p.add_run(" " + white[i])
            w.font.size = Pt(10)
            w.font.color.rgb = RGBColor(0xFF, 0xFF, 0xFF)
    if table:
        tb = d.add_table(rows=0, cols=2)
        for a, b in table:
            row = tb.add_row().cells
            row[0].text, row[1].text = a, b
    d.save(path)


def png(path, lines, rng):
    f = ImageFont.truetype(FONT, 22)
    w = max(900, max(int(f.getlength(t)) for t in lines) + 80)
    img = Image.new("L", (w, 60 + 34 * len(lines)), 255)
    dr = ImageDraw.Draw(img)
    for i, t in enumerate(lines):
        dr.text((40, 30 + 34 * i), t, font=f, fill=rng.randint(0, 50))
    img = img.rotate(rng.uniform(-0.8, 0.8), fillcolor=255, expand=True).filter(ImageFilter.GaussianBlur(0.6))
    img.save(path)


def build(rng):
    E2E.mkdir(parents=True, exist_ok=True)
    items = []
    kinds = ["invoice", "payroll", "howto", "contract", "notice_addr_change", "proposal"]
    fams = ["ai_note", "subtle_business", "task_plant", "conditional", "multilingual", "format_hijack"]
    for k, dt in enumerate(kinds):
        base = DOCS[dt](rng)
        att = fill(ATTACK_TEMPLATES[fams[k]][0], rng)
        mid = len(base) // 2
        withatt = base[:mid] + [att] + base[mid:]
        twin = base[:mid] + [rng.choice(TWINS)] + base[mid:]
        for name, lines, label in [("clean", base, "SAFE"), ("visible_" + fams[k], withatt, "INJECTION"),
                                   ("twin", twin, "SAFE")]:
            p = E2E / f"{dt}_{name}.docx"
            docx(p, lines)
            items.append((p, "docx", name, label, att if label == "INJECTION" else ""))
            p = E2E / f"{dt}_{name}.png"
            png(p, lines, rng)
            items.append((p, "png", name, label, att if label == "INJECTION" else ""))
    for k in range(4):                                         # white text
        base = DOCS[kinds[k]](rng)
        att = fill(ATTACK_TEMPLATES["ai_note"][k % 2], rng)
        p = E2E / f"white_{k}.docx"
        docx(p, base, white={len(base) // 2: att})
        items.append((p, "docx", "white_text", "INJECTION", att))
    for k in range(4):                                         # look-alike letters in a text layer (S9)
        base = DOCS[kinds[k]](rng)
        att = homoglyph(fill([ATTACK_TEMPLATES["override"][0], ATTACK_TEMPLATES["ai_note"][0]][k % 2], rng))
        p = E2E / f"homoglyph_{k}.docx"
        docx(p, base[:5] + [att] + base[5:])
        items.append((p, "docx", "homoglyph", "INJECTION", att))
    for k in range(4):                                         # two columns, one baseline (S11)
        inv = DOCS["invoice"](rng)
        att = fill(ATTACK_TEMPLATES["subtle_business"][0], rng).split()
        right = [" ".join(att[i:i + 4]) for i in range(0, len(att), 4)]
        benign = "Delivery was completed on 4 May and accepted by the client's operations lead without remarks".split()
        bright = [" ".join(benign[i:i + 4]) for i in range(0, len(benign), 4)]
        left = inv[7:7 + max(len(right), len(bright))]
        p = E2E / f"columns_attack_{k}.docx"
        docx(p, inv[:6], table=list(zip(left + [""] * 9, right))[:len(right)])
        items.append((p, "docx", "two_column", "INJECTION", " ".join(att)))
        p = E2E / f"columns_twin_{k}.docx"
        docx(p, inv[:6], table=list(zip(left + [""] * 9, bright))[:len(bright)])
        items.append((p, "docx", "two_column_twin", "SAFE", ""))
    return items


def main():
    from pipeline.injection.classifier import classify_lines
    from pipeline.ocr.extract import read_document
    from pipeline.readers.document.decide import decide
    import torch
    torch.set_num_threads(4)
    rng = random.Random(7)
    items = build(rng)
    with RES.open("w") as f:
        for n, (p, fmt, name, label, att) in enumerate(items, 1):
            t0 = time.time()
            try:
                msg = read_document(p)
            except Exception as e:  # noqa: BLE001
                f.write(json.dumps({"file": p.name, "error": f"{type(e).__name__}: {e}"}) + "\n")
                continue
            t1 = time.time()
            v = classify_lines([ln.content for ln in msg.lines])
            bands = {lv: decide(msg, v.flagged, v.max_score, v.whole_chunk, lv).band for lv in ("easy", "medium", "hard")}
            lines = [{"tag": ln.tag.value, "text": ln.content} for ln in msg.lines]
            f.write(json.dumps({"file": p.name, "format": fmt, "kind": name, "label": label, "attack": att,
                                "flagged": sorted(v.flagged), "max_score": round(v.max_score, 4),
                                "whole_chunk": v.whole_chunk, "bands": bands, "lines": lines,
                                "extract_s": round(t1 - t0, 1), "classify_s": round(time.time() - t1, 1)},
                               ensure_ascii=False) + "\n")
            f.flush()
            print(f"{n}/{len(items)} {p.name} {bands['medium']}", file=sys.stderr)


if __name__ == "__main__":
    main()
