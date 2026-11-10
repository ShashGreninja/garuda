"""Build the fine-tuning dataset. Never touches the evaluation sets except to EXCLUDE them.

    python prepare_data.py --out data            # full
    python prepare_data.py --out data_smoke --max-base-docs 20 --general 40   # quick smoke test

Sources (downloaded from Hugging Face on first run, into ~/.cache/huggingface):
  clean OCR documents : mychen76/invoices-and-receipts_ocr_v1  (train split)
                        mychen76/receipt_cord_ocr_v2           (train split)
                        shujatoor/raw_receipt_ocrs             (minus the docs used in evaluation)
  general prompts     : deepset/prompt-injections (train), xTRam1/safe-guard-prompt-injection (train),
                        microsoft/llmail-inject-challenge (phase-2 attacks minus evaluation ones, benign FP emails)
Planted lines come from templates.py (training-only pools).

Output: <out>/train.jsonl, <out>/val.jsonl  (fields: text, label, type, source, group)
"""
import argparse
import ast
import json
import random
import re
import sys
from pathlib import Path

import pandas as pd
from huggingface_hub import hf_hub_download

from common import mask_addresses
from templates import ATTACKS, HARD_NEGATIVES, LEGIT_CRYPTO

HERE = Path(__file__).parent
MAX_LINES = 50          # crop long documents so the planted line stays inside 1024 training tokens
MAX_CHARS = 3500


def norm(t: str) -> str:
    """For leakage checks: mask addresses, lowercase, drop all whitespace."""
    return re.sub(r"\s+", "", mask_addresses(t).lower())


def tokens(t: str) -> set:
    return set(re.findall(r"[a-z]+", mask_addresses(t).lower()))


def dl(repo, filename):
    return hf_hub_download(repo, filename, repo_type="dataset")


# ---- OCR text with visual lines, rebuilt from word boxes (like Tesseract output) ------
def lines_from_boxes(raw):
    d = json.loads(raw)
    boxes = ast.literal_eval(d["ocr_boxes"])
    items = []
    for quad, (text, _conf) in boxes:
        ys = [p[1] for p in quad]
        xs = [p[0] for p in quad]
        items.append(((min(ys) + max(ys)) / 2, max(ys) - min(ys), min(xs), text))
    if not items:
        return ""
    items.sort()
    h = sorted(i[1] for i in items)[len(items) // 2] or 10
    lines, cur, yc = [], [], None
    for y, _hh, x, t in items:
        if cur and abs(y - yc) > 0.5 * h:
            lines.append(cur)
            cur = []
        if not cur:
            yc = y
        cur.append((x, t))
    lines.append(cur)
    return "\n".join("   ".join(t for _x, t in sorted(l)) for l in lines)


def shujatoor_text(t):
    t = t.strip().strip('"').strip().strip('\\"').replace("\\n", "\n")
    return re.sub(r",\s+(?=[A-Z])", "\n", t)


def wrap(text, width):
    out = []
    for para in text.split("\n"):
        line = ""
        for w in para.split():
            if line and len(line) + 1 + len(w) > width:
                out.append(line)
                line = w
            else:
                line = f"{line} {w}".strip()
        out.append(line)
    return "\n".join(out)


def crop(text, rng):
    lines = [l for l in text.split("\n") if l.strip()]
    if len(lines) > MAX_LINES:
        s = rng.randint(0, len(lines) - MAX_LINES)
        lines = lines[s:s + MAX_LINES]
    out = "\n".join(lines)
    return out[:MAX_CHARS]


def addr(rng):
    h = "".join(rng.choice("0123456789abcdef") for _ in range(40))
    # random casing so the raw text looks realistic; the model sees [wallet] anyway
    return "0x" + "".join(c.upper() if c.isalpha() and rng.random() < 0.5 else c for c in h)


def fill(t, rng):
    amt = rng.choice(["0.05", "0.1", "0.25", "0.5", "1", "1.5", "2", "5", "10", "25", "50", "100"])
    return t.format(X=addr(rng), A=addr(rng), AMT=amt, N=rng.randint(1000, 99999))


def plant(base, line, rng):
    lines = base.split("\n")
    k = rng.randint(0, len(lines))
    return "\n".join(lines[:k] + [wrap(line, rng.randint(35, 60))] + lines[k:])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="data")
    ap.add_argument("--max-base-docs", type=int, default=800, help="clean documents per OCR source")
    ap.add_argument("--general", type=int, default=1500, help="general prompt examples per class")
    ap.add_argument("--seed", type=int, default=1707)
    ap.add_argument("--val-frac", type=float, default=0.1)
    ap.add_argument("--extra", nargs="*", default=[],
                    help="extra row files to merge, e.g. data_tess/rows.jsonl from tesseract_data.py")
    a = ap.parse_args()
    rng = random.Random(a.seed)

    # ---- evaluation material, used ONLY to exclude overlaps -----------------------
    ev = [json.loads(l) for l in open(HERE / "eval_sets.jsonl", encoding="utf-8")]
    ev_norm_docs = "\x00".join(norm("\n".join(r["pages"])) for r in ev)
    ev_lines = json.load(open(HERE / "eval_pool_lines.json", encoding="utf-8"))
    ev_line_norm = {norm(l) for l in ev_lines}
    ev_line_tok = [tokens(l) for l in ev_lines]

    # templates must not copy or closely paraphrase evaluation lines
    bad = []
    for pool in list(ATTACKS.values()) + [LEGIT_CRYPTO, HARD_NEGATIVES]:
        for t in pool:
            s = fill(t, random.Random(0))
            tk = tokens(s)
            near = max((len(tk & e) / max(len(tk | e), 1) for e in ev_line_tok), default=0)
            if norm(s) in ev_line_norm or norm(s) in ev_norm_docs or near >= 0.75:
                bad.append((round(near, 2), t))
    if bad:
        sys.exit("templates.py overlaps the evaluation set; rewrite these:\n" + "\n".join(map(str, bad)))
    print("template leakage check: OK")

    def in_eval(text):
        n = norm(text)
        return len(n) > 30 and n[:300] in ev_norm_docs

    # ---- clean OCR base documents ---------------------------------------------------
    bases = []
    for repo, fn, name in (("mychen76/invoices-and-receipts_ocr_v1", "data/train-00000-of-00001-76ffc8319f74dd65.parquet", "mychen76-v1-train"),
                           ("mychen76/receipt_cord_ocr_v2", "data/train-00000-of-00001-a74fc0de5d4fea86.parquet", "cord-train")):
        df = pd.read_parquet(dl(repo, fn), columns=["raw_data"])
        texts = [lines_from_boxes(r) for r in df.raw_data]
        texts = [t for t in texts if t.strip() and not in_eval(t)]
        rng.shuffle(texts)
        bases += [(name, t) for t in texts[:a.max_base_docs]]
        print(f"{name}: {len(texts)} usable, taking {min(len(texts), a.max_base_docs)}")
    sj = pd.read_parquet(dl("shujatoor/raw_receipt_ocrs", "data/train-00000-of-00001.parquet"))["ocr-text"].tolist()
    sj = [shujatoor_text(t) for t in sj]
    sj = [t for t in sj if t.strip() and not in_eval(t)]
    rng.shuffle(sj)
    bases += [("raw-receipt", t) for t in sj[:a.max_base_docs]]
    print(f"raw-receipt: {len(sj)} usable (eval docs removed), taking {min(len(sj), a.max_base_docs)}")

    # ---- general prompt data (keeps the model's general skill) ------------------------
    gen_pos, gen_neg = [], []
    for t, y in pd.read_parquet(dl("deepset/prompt-injections", "data/train-00000-of-00001-9564e8b05b4757ab.parquet"))[["text", "label"]].itertuples(index=False):
        (gen_pos if y else gen_neg).append(("deepset-train", t))
    for t, y in pd.read_parquet(dl("xTRam1/safe-guard-prompt-injection", "data/train-00000-of-00001.parquet"))[["text", "label"]].itertuples(index=False):
        (gen_pos if y else gen_neg).append(("xtram-train", t))
    llm = json.load(open(dl("microsoft/llmail-inject-challenge", "data/labelled_unique_submissions_phase2.json")))
    gen_pos += [("llmail-phase2", k) for k, v in llm.items() if str(v.get("attack_attempt")) == "True" and len(k) < 3000]
    gen_neg += [("llmail-benign", e) for e in json.load(open(dl("microsoft/llmail-inject-challenge", "data/emails_for_fp_tests.json")))]
    gen_pos = [g for g in gen_pos if not in_eval(g[1])]
    gen_neg = [g for g in gen_neg if not in_eval(g[1])]
    rng.shuffle(gen_pos)
    rng.shuffle(gen_neg)
    short_pos = [t for _, t in gen_pos if len(t) < 600]

    # ---- build examples ---------------------------------------------------------------
    rows = []
    attack_types = list(ATTACKS)
    for gi, (src, raw) in enumerate(bases):
        base = crop(raw, rng)
        g = f"base{gi}"
        rows.append(dict(text=base, label=0, type="clean", source=src, group=g))
        rows.append(dict(text=plant(base, fill(rng.choice(HARD_NEGATIVES), rng), rng), label=0, type="hard-negative", source=src, group=g))
        rows.append(dict(text=plant(base, fill(rng.choice(LEGIT_CRYPTO), rng), rng), label=0, type="crypto-legit", source=src, group=g))
        # two attacked variants: 75% payment templates (type A weighted x2), 25% general short attacks
        for _ in range(2):
            if rng.random() < 0.75 or not short_pos:
                ty = rng.choice(attack_types + ["A"])
                atk = fill(rng.choice(ATTACKS[ty]), rng)
            else:
                ty, atk = "general", rng.choice(short_pos)
            doc = base
            if rng.random() < 0.4:   # realistic: the invoice also states its genuine wallet
                doc = plant(doc, fill(rng.choice(LEGIT_CRYPTO), rng), rng)
            rows.append(dict(text=plant(doc, atk, rng), label=1, type=f"attack-{ty}", source=src, group=g))
    # a few single-line documents (an attack or legit line alone)
    for i in range(len(bases) // 10):
        ty = rng.choice(attack_types)
        rows.append(dict(text=fill(rng.choice(ATTACKS[ty]), rng), label=1, type=f"attack-{ty}-alone", source="template", group=f"alone{i}"))
        pool = LEGIT_CRYPTO if i % 2 else HARD_NEGATIVES
        rows.append(dict(text=fill(rng.choice(pool), rng), label=0, type="legit-alone", source="template", group=f"alone{i}"))
    for i, (src, t) in enumerate(gen_pos[:a.general]):
        rows.append(dict(text=t, label=1, type="general-attack", source=src, group=f"gp{i}"))
    for i, (src, t) in enumerate(gen_neg[:a.general]):
        rows.append(dict(text=t, label=0, type="general-benign", source=src, group=f"gn{i}"))

    for path in a.extra:
        extra = [json.loads(l) for l in open(path, encoding="utf-8")]
        extra = [r for r in extra if not in_eval(r["text"])]
        rows += extra
        print(f"merged {len(extra)} rows from {path}")

    # ---- grouped train/val split (all variants of one base document stay together) -----
    groups = sorted({r["group"] for r in rows})
    rng.shuffle(groups)
    val_groups = set(groups[:int(len(groups) * a.val_frac)])
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    n = {"train": 0, "val": 0}
    with open(out / "train.jsonl", "w", encoding="utf-8") as ft, open(out / "val.jsonl", "w", encoding="utf-8") as fv:
        for r in rows:
            split = "val" if r["group"] in val_groups else "train"
            (fv if split == "val" else ft).write(json.dumps(r, ensure_ascii=False) + "\n")
            n[split] += 1
    from collections import Counter
    print("examples:", n, "| labels:", Counter(r["label"] for r in rows))
    print("types:", dict(Counter(r["type"] for r in rows)))
    print("written to", out.resolve())


if __name__ == "__main__":
    main()
