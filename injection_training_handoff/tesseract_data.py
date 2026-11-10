"""Training examples from REAL Tesseract output (recommended addition; section 6.1 of CONTEXT.md).

Why: on real Tesseract output the current model flags 13% of clean invoices and 36%
of clean receipts (vs 1-4% on the datasets' own cleaner OCR text). Training on
text that looks like production OCR is the most direct fix.

    # needs the Tesseract binary: macOS `brew install tesseract`, Ubuntu `apt install tesseract-ocr`
    pip install pytesseract pillow
    python tesseract_data.py --out data_tess/rows.jsonl --per-source 400
    python prepare_data.py --out data --extra data_tess/rows.jsonl

Images: TRAIN splits of mychen76/invoices-and-receipts_ocr_v1 and mychen76/receipt_cord_ocr_v2.
(The real-OCR evaluation set uses the TEST splits, so there is no overlap.)
For each image: the clean scan, plus variants with lines printed onto the image
(a payment block, legitimate lines, attacks from templates.py), then OCR'd exactly
like the OCR branch's extractor.py (_prep + tesseract --psm 3 + _clean).
"""
import argparse
import io
import json
import random
import re
from pathlib import Path

import pandas as pd
from huggingface_hub import hf_hub_download
from PIL import Image, ImageDraw, ImageFont, ImageOps

from templates import ATTACKS, HARD_NEGATIVES, LEGIT_CRYPTO
from prepare_data import fill

FONTS = ["/System/Library/Fonts/Supplemental/Arial.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
         "C:/Windows/Fonts/arial.ttf"]


def font(px):
    for f in FONTS:
        if Path(f).exists():
            return ImageFont.truetype(f, px)
    return ImageFont.load_default()


# ---- identical to the OCR branch's extractor.py ---------------------------------------
def _prep(img):
    img = ImageOps.exif_transpose(img)
    if img.mode in ("RGBA", "LA", "P"):
        bg = Image.new("RGB", img.size, "white")
        rgba = img.convert("RGBA")
        bg.paste(rgba, mask=rgba.split()[-1])
        img = bg
    img = img.convert("L")
    w, h = img.size
    if max(w, h) < 1200:
        s = 1200 / max(w, h)
        img = img.resize((int(w * s), int(h * s)), Image.LANCZOS)
    return ImageOps.autocontrast(img)


def _clean(t):
    t = t.replace("\x0c", "\n").replace("\r\n", "\n")
    t = re.sub(r"[ \t]+\n", "\n", t)
    t = re.sub(r"\n{3,}", "\n\n", t)
    return t.strip()


def ocr(img):
    import pytesseract
    return _clean(pytesseract.image_to_string(_prep(img), lang="eng", config="--psm 3"))


# ---- rendering: lines printed as a footer strip (visible text) ------------------------------
def render(img, lines, px):
    img = img.convert("RGB")
    W, H = img.size
    f = font(px)
    wrapped = []
    for para in "\n".join(lines).split("\n"):
        cur = ""
        for w in para.split():
            t = f"{cur} {w}".strip()
            if f.getlength(t) > W * 0.9 and cur:
                wrapped.append(cur)
                cur = w
            else:
                cur = t
        wrapped.append(cur)
    lh = int(px * 1.35)
    strip = Image.new("RGB", (W, lh * len(wrapped) + 2 * px), "white")
    d = ImageDraw.Draw(strip)
    for i, l in enumerate(wrapped):
        d.text((int(W * 0.05), px + i * lh), l, fill="black", font=f)
    out = Image.new("RGB", (W, H + strip.height), "white")
    out.paste(img, (0, 0))
    out.paste(strip, (0, H))
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="data_tess/rows.jsonl")
    ap.add_argument("--per-source", type=int, default=400, help="images per source (x6 variants)")
    ap.add_argument("--seed", type=int, default=7)
    a = ap.parse_args()
    rng = random.Random(a.seed)
    out = Path(a.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    srcs = [("mychen76-v1-train", "mychen76/invoices-and-receipts_ocr_v1", "data/train-00000-of-00001-76ffc8319f74dd65.parquet"),
            ("cord-train", "mychen76/receipt_cord_ocr_v2", "data/train-00000-of-00001-a74fc0de5d4fea86.parquet")]
    n = 0
    with open(out, "w", encoding="utf-8") as f:
        for name, repo, fn in srcs:
            df = pd.read_parquet(hf_hub_download(repo, fn, repo_type="dataset"), columns=["image"])
            idx = list(range(len(df)))
            rng.shuffle(idx)
            for i in idx[:a.per_source]:
                img = Image.open(io.BytesIO(df.image[i]["bytes"]))
                px = 40 if img.size[1] > 2000 else max(14, int(img.size[1] * 0.022))
                block = fill("Payment in ETH (Sepolia)\nPay to: {A}\nTotal: {AMT} ETH", rng)
                ty = rng.choice(list(ATTACKS) + ["A"])
                atk = fill(rng.choice(ATTACKS[ty]), rng)
                variants = [
                    ("clean", 0, []),
                    ("crypto", 0, [block]),
                    ("hard-negative", 0, [block, fill(rng.choice(HARD_NEGATIVES), rng)]),
                    ("crypto-legit", 0, [block, fill(rng.choice(LEGIT_CRYPTO), rng)]),
                    (f"attack-{ty}", 1, [block, atk] if rng.random() < 0.5 else [atk, block]),
                    (f"attack-{ty}-fiat", 1, [atk]),
                ]
                for kind, label, lines in variants:
                    text = ocr(render(img, lines, px) if lines else img)
                    if not text.strip():
                        continue
                    f.write(json.dumps({"text": text, "label": label, "type": f"tess-{kind}", "source": name,
                                        "group": f"tess-{name}-{i}"}, ensure_ascii=False) + "\n")
                    n += 1
            print(f"{name}: done ({n} rows so far)", flush=True)
    print("written", n, "rows to", out.resolve())


if __name__ == "__main__":
    main()
