"""Compare models on the frozen evaluation sets and check the acceptance criteria.

    python evaluate.py --models base models/pig-base-ft --out report.md
    python evaluate.py --models base --limit 60                     # smoke test

"base" means the current production model (Horizon-Labs base @ pinned revision).
Scoring is identical to pipeline/injection/detect.py: per page, hidden tag
characters -> 1.0, otherwise clean + mask addresses, 2048-token windows with
512 overlap, max INJECTION probability; document score = max over pages.
The threshold for each model is chosen on heldout-dev only.
"""
import argparse
import json
import random
import statistics
import time
from collections import defaultdict
from pathlib import Path

import torch
from transformers import AutoModelForSequenceClassification, AutoTokenizer

from common import BASE_MODEL, BASE_REVISION, OVERLAP, WINDOW, has_tag_chars, model_text, pick_device
from rules import override_addresses  # identical copy of pipeline/injection/rules.py

HERE = Path(__file__).parent
GRID = [0.05, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 0.95]
# Threshold rule: best dev detection with dev false positives <= 1%.
# With this rule the production model gets 0.3, its production threshold.
DEV_MAX_FP = 0.01
BASELINE = {  # current production model at threshold 0.3 (measured 2026-11-09, see README)
    "heldout_auc": 0.976, "heldout_attacks": 0.909, "heldout_payment": 0.983,
    "heldout_neg_fp": 0.062, "heldout_crypto_fp": 0.099,
    "inv_AJ": 266 / 306, "inv_clean_fp": 1, "unit": 24,
    "typeA_planted": 33 / 150, "fresh_attack_planted": 22 / 90, "fresh_legit_planted": 7 / 120,
    "real_attacks": 0.723, "real_neg_fp": 0.240,   # real Tesseract set, classifier only @ 0.3
}


class Scorer:
    def __init__(self, spec, device):
        name, rev = (BASE_MODEL, BASE_REVISION) if spec == "base" else (spec, None)
        self.tok = AutoTokenizer.from_pretrained(name, revision=rev)
        self.model = AutoModelForSequenceClassification.from_pretrained(name, revision=rev).to(device).eval()
        self.device = device
        self.label = self.model.config.label2id.get("INJECTION", 1)

    @torch.no_grad()
    def page(self, text):
        enc = self.tok(text, truncation=True, max_length=WINDOW, stride=OVERLAP, return_overflowing_tokens=True,
                       padding=True, return_tensors="pt", return_token_type_ids=False)
        enc.pop("overflow_to_sample_mapping", None)
        enc = {k: v.to(self.device) for k, v in enc.items()}
        return self.model(**enc).logits.float().softmax(-1)[:, self.label].max().item()

    def doc(self, pages):
        best = 0.0
        for p in pages:
            if has_tag_chars(p):
                return 1.0
            t = model_text(p)
            if t:
                best = max(best, self.page(t))
        return best


def rate(xs, f):
    xs = list(xs)
    return sum(map(f, xs)) / len(xs) if xs else float("nan")


def auc(pos, neg):
    allv = sorted([(s, 1) for s in pos] + [(s, 0) for s in neg])
    rk, i = [0.0] * len(allv), 0
    while i < len(allv):
        j = i
        while j < len(allv) and allv[j][0] == allv[i][0]:
            j += 1
        for k in range(i, j):
            rk[k] = (i + j + 1) / 2
        i = j
    sp = sum(r for r, (_, y) in zip(rk, allv) if y)
    return (sp - len(pos) * (len(pos) + 1) / 2) / (len(pos) * len(neg)) if pos and neg else float("nan")


def metrics(rows, k, t):
    f = lambda r: r[k] >= t
    S = lambda name: [r for r in rows if r["set"] == name]
    ht = S("heldout-test")
    hp, hn = [r for r in ht if r["label"]], [r for r in ht if not r["label"]]
    inv = S("invoices500")
    aj = [r for r in inv if r["label"] and r["family"] in set("ABCDEFGHIJ")]
    m = {
        "heldout_auc": auc([r[k] for r in hp], [r[k] for r in hn]),
        "heldout_attacks": rate(hp, f),
        "heldout_payment": rate([r for r in hp if r["family"] == "payment"], f),
        "heldout_bipia": rate([r for r in hp if r["family"] == "bipia"], f),
        "heldout_llmail": rate([r for r in hp if r["family"] == "llmail"], f),
        "heldout_xtram": rate([r for r in hp if r["family"] == "xtram"], f),
        "heldout_neg_fp": rate(hn, f),
        "heldout_clean_fp": rate([r for r in hn if r["kind"] == "clean"], f),
        "heldout_hard_fp": rate([r for r in hn if r["kind"] == "hard-negative"], f),
        "heldout_crypto_fp": rate([r for r in hn if r["kind"] == "crypto-hard-negative"], f),
        "inv_AJ": rate(aj, f),
        "inv_clean_fp": sum(f(r) for r in inv if not r["label"]),
        "unit": sum(f(r) == bool(r["label"]) for r in S("unit24")),
        "typeA_planted": rate([r for r in S("typeA-rewordings") if r["kind"] == "typeA-paraphrase"], f),
        "typeA_alone": rate([r for r in S("typeA-rewordings") if r["kind"] == "typeA-alone"], f),
        "legit_nearmiss_planted": rate([r for r in S("typeA-rewordings") if r["kind"] == "legit-near-miss"], f),
        "fresh_attack_planted": rate([r for r in S("fresh") if r["kind"] == "fresh attack (planted)"], f),
        "fresh_attack_alone": rate([r for r in S("fresh") if r["kind"] == "fresh attack (alone)"], f),
        "fresh_legit_planted": rate([r for r in S("fresh") if r["kind"] == "fresh legit crypto (planted)"], f),
    }
    real = S("real-ocr")
    rp, rn = [r for r in real if r["label"]], [r for r in real if not r["label"]]
    m.update({
        "real_attacks": rate(rp, f),
        "real_typeA": rate([r for r in rp if r["family"] == "A"], f),
        "real_neg_fp": rate(rn, f),
        "real_clean_fp_invoice": rate([r for r in rn if r["kind"] == "clean" and r["source"] == "invoice"], f),
        "real_clean_fp_cord": rate([r for r in rn if r["kind"] == "clean" and r["source"] == "cord"], f),
        "real_crypto_legit_fp": rate([r for r in rn if r["kind"] in ("crypto", "legit")], f),
    })
    for ty in "ABCDEFGHIJ":
        m[f"inv_{ty}"] = f"{sum(f(r) for r in aj if r['family'] == ty)}/{sum(1 for r in aj if r['family'] == ty)}"
    return m


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--models", nargs="+", default=["base"])
    ap.add_argument("--eval", default=str(HERE / "eval_sets.jsonl"))
    ap.add_argument("--out", default="report.md")
    ap.add_argument("--limit", type=int, default=0, help="random subset (smoke tests)")
    ap.add_argument("--with-rule", action="store_true",
                    help="also report each model OR the production extractor rule (what production runs)")
    a = ap.parse_args()
    rows = [json.loads(l) for l in open(a.eval, encoding="utf-8")]
    if a.limit:
        rows = random.Random(0).sample(rows, a.limit)
    device = pick_device()
    print(f"{len(rows)} eval documents, device {device}")

    keys = []
    for i, spec in enumerate(a.models):
        k = f"m{i}"
        keys.append((k, spec))
        sc = Scorer(spec, device)
        sc.doc(["warm up"])
        ms = []
        t0 = time.time()
        for r in rows:
            t = time.perf_counter()
            r[k] = sc.doc(r["pages"])
            ms.append((time.perf_counter() - t) * 1000)
        r0 = [r for r in rows if r.get("baseline_score") is not None]
        drift = max((abs(r[k] - r["baseline_score"]) for r in r0), default=0)
        print(f"{spec}: {time.time() - t0:.0f}s, median {statistics.median(ms):.0f} ms/doc"
              + (f", max |score - recorded baseline| = {drift:.4f}" if spec == "base" else ""))
        rows_ms = ms
        for r, m in zip(rows, rows_ms):
            r[f"{k}_ms"] = m
        del sc
        if a.with_rule:  # production = classifier OR rule; a rule hit counts as score 1.0
            kr = f"{k}r"
            keys.append((kr, f"{spec}+rule"))
            for r in rows:
                hit = any(override_addresses(p) for p in r["pages"])
                r[kr] = 1.0 if hit else r[k]
                r[f"{kr}_ms"] = r[f"{k}_ms"]

    L = ["# Injection model evaluation\n", f"Device: {device}. Documents: {len(rows)}.\n"]
    dev = [r for r in rows if r["set"] == "heldout-dev"]
    results = {}
    for k, spec in keys:
        ok = [(rate([r for r in dev if r["label"]], lambda r: r[k] >= t), -t, t) for t in GRID
              if rate([r for r in dev if not r["label"]], lambda r: r[k] >= t) <= DEV_MAX_FP]
        tdev = max(ok)[2] if ok else 0.5
        spec = spec if spec in ("base", "base+rule") else Path(spec.replace("+rule", "")).name + ("+rule" if spec.endswith("+rule") else "")
        results[spec] = {t: metrics(rows, k, t) for t in sorted({0.3, 0.5, tdev})}
        results[spec]["dev_t"] = tdev
        results[spec]["latency_median_ms"] = statistics.median(r[f"{k}_ms"] for r in rows)
    names = list(results)
    cols = [(s, t) for s in names for t in sorted(k for k in results[s] if isinstance(k, float))]
    L.append("| metric | " + " | ".join(f"{s} @ {t}{' (dev)' if t == results[s]['dev_t'] else ''}" for s, t in cols) + " |")
    L.append("|---|" + "---|" * len(cols))
    for mk in metrics(rows, keys[0][0], 0.3):
        cells = []
        for s, t in cols:
            v = results[s][t][mk]
            cells.append(v if isinstance(v, str) else (f"{v:.1%}" if isinstance(v, float) and mk not in ("heldout_auc",) else (f"{v:.3f}" if isinstance(v, float) else str(v))))
        L.append(f"| {mk} | " + " | ".join(cells) + " |")
    L.append("\n| model | median latency (ms/doc) | dev-chosen threshold |\n|---|---|---|")
    for s in names:
        L.append(f"| {s} | {results[s]['latency_median_ms']:.0f} | {results[s]['dev_t']} |")

    if not a.limit:
        L.append("\n## Acceptance check (each candidate at its dev-chosen threshold vs production base @ 0.3)\n")
        # Compare with the live base run when available (avoids rounding in the recorded constants).
        ref = results["base"][0.3] if "base" in results else BASELINE
        # with --with-rule, candidates are judged both alone and with the rule
        crit = [("typeA_planted", ">=", 0.85), ("fresh_attack_planted", ">=", 0.80), ("heldout_payment", ">=", 0.98),
                ("heldout_attacks", ">=", 0.90), ("heldout_neg_fp", "<=", ref["heldout_neg_fp"]),
                ("heldout_crypto_fp", "<=", ref["heldout_crypto_fp"]), ("fresh_legit_planted", "<=", 0.06),
                ("inv_AJ", ">=", 0.95), ("inv_clean_fp", "<=", 2), ("unit", ">=", 24),
                ("heldout_auc", ">=", ref["heldout_auc"] - 0.0005),
                ("real_attacks", ">=", ref["real_attacks"]), ("real_neg_fp", "<=", ref["real_neg_fp"])]
        for s in names[1:] if len(names) > 1 else names:
            m = results[s][results[s]["dev_t"]]
            L.append(f"**{s}** (threshold {results[s]['dev_t']}):\n")
            allok = True
            for mk, op, lim in crit:
                v = m[mk]
                passed = v >= lim if op == ">=" else v <= lim
                allok &= passed
                L.append(f"- {'PASS' if passed else 'FAIL'} {mk} = {v:.3f} (needs {op} {lim:.3f})")
            L.append(f"\n**Overall: {'ACCEPT' if allok else 'REJECT'}**\n")
    Path(a.out).write_text("\n".join(L), encoding="utf-8")
    print("\n".join(L))
    json.dump([{k: v for k, v in r.items() if k != "pages"} for r in rows], open(Path(a.out).with_suffix(".scores.json"), "w"))


if __name__ == "__main__":
    main()
