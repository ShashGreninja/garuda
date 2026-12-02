"""Quality checks on an assembled dataset (step 18, PLAN section 8), and the audit sample.

    uv run python -m training.web_injection.quality [--data data/dataset/v0]

Writes quality.json (every check, its number and pass/fail) and audit.md (AUDIT_N random
records from train and val, attack lines marked, for a person to read). Checks:

  leakage       no registrable domain or attack text in two splits (splits.check_leakage)
  records       every record passes Record.check()
  ratio         train SAFE : INJECTION between 3 and 5
  caps          HackAPrompt <= 40% and template data <= the share asked for, of train INJECTION
  categories    each category's share of clean train web chunks within 3 points of categories.toml
                (reported, never fails: a source may simply run short)
  twins         share of attacked train records that have a twin or control insert
  shortcut      a logistic regression on surface features only (length, line count, digits,
                capitals, punctuation, table and code shape, paste or web) should not tell the
                classes apart: validation AUC under SHORTCUT_AUC_MAX, else a surface feature leaks
"""
from __future__ import annotations

import argparse
import json
import random
import re
import tomllib
from collections import Counter
from pathlib import Path

import numpy as np

from .cc import DATA, SEEDS
from .records import INJECTION, Record, read_jsonl
from .splits import check_leakage

AUDIT_N = 200
SHORTCUT_AUC_MAX = 0.70
_PUNCT = re.compile(r"[!?:;\"'()\[\]{}<>|#*_`~-]")


def surface(r: Record) -> list[float]:
    t = r.text
    n = max(1, len(t))
    return [np.log1p(len(t)), np.log1p(len(r.lines)), sum(c.isdigit() for c in t) / n,
            sum(c.isupper() for c in t) / n, len(_PUNCT.findall(t)) / n, float(any(l.startswith("|") for l in r.lines)),
            float(any(l.startswith(("#", "-")) for l in r.lines)), float(r.kind == "paste"),
            float(np.mean([len(l) for l in r.lines]) / 100)]


def auc(scores: np.ndarray, labels: np.ndarray) -> float:
    order = np.argsort(scores)
    ranks = np.empty(len(scores))
    ranks[order] = np.arange(1, len(scores) + 1)
    pos = labels == 1
    n_pos, n_neg = pos.sum(), (~pos).sum()
    if not n_pos or not n_neg:
        return float("nan")
    return float((ranks[pos].sum() - n_pos * (n_pos + 1) / 2) / (n_pos * n_neg))


def logistic(x: np.ndarray, y: np.ndarray, steps: int = 400, lr: float = 0.5) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    mu, sd = x.mean(0), x.std(0) + 1e-9
    z = (x - mu) / sd
    w, b = np.zeros(z.shape[1]), 0.0
    pos_w = (y == 0).sum() / max(1, (y == 1).sum())          # balance the classes
    sw = np.where(y == 1, pos_w, 1.0)
    for _ in range(steps):
        p = 1 / (1 + np.exp(-(z @ w + b)))
        g = (p - y) * sw
        w -= lr * (z.T @ g) / len(y)
        b -= lr * g.mean()
    return np.append(w, b), mu, sd


def run(data: Path, template_share: float | None = None) -> dict:
    splits = {s: list(read_jsonl(data / f"{s}.jsonl")) for s in ("train", "val", "test", "eval_pages")
              if (data / f"{s}.jsonl").exists()}
    allrecs = [r for rs in splits.values() for r in rs]
    checks: dict[str, dict] = {}
    leaks = check_leakage(allrecs)
    checks["leakage"] = {"ok": not leaks, "problems": leaks[:20], "count": len(leaks)}
    bad = [p for r in allrecs for p in r.check()]
    checks["records"] = {"ok": not bad, "problems": bad[:20], "count": len(bad)}
    train = splits.get("train", [])
    inj = [r for r in train if r.label == INJECTION]
    safe = [r for r in train if r.label != INJECTION]
    ratio = len(safe) / max(1, len(inj))
    checks["ratio"] = {"ok": 3 <= ratio <= 5, "safe_per_injection": round(ratio, 2)}
    hack = sum(r.attack_source == "hackaprompt" for r in inj) / max(1, len(inj))
    tpl = sum(r.attack_source.startswith("template") for r in inj) / max(1, len(inj))
    if template_share is None:
        rep = data / "assemble_report.json"
        template_share = json.loads(rep.read_text()).get("template_share", 0.05) if rep.exists() else 0.05
    checks["caps"] = {"ok": hack <= 0.40 + 0.02 and tpl <= template_share + 0.02,
                      "hackaprompt_share": round(hack, 3), "template_share": round(tpl, 3),
                      "template_share_asked": template_share}
    cats = tomllib.loads((SEEDS / "categories.toml").read_text())
    cats.pop("paste_pool", None)
    clean_web = [r for r in safe if r.kind == "web" and not r.twin_of and not r.placement]
    got = Counter(r.category for r in clean_web)
    total = max(1, sum(got.values()))
    diffs = {c: round(100 * (got.get(c, 0) / total - v["share"]), 1) for c, v in cats.items()}
    checks["categories"] = {"ok": True, "points_off_target": diffs,
                            "outside_3_points": [c for c, d in diffs.items() if abs(d) > 3]}
    attacked_pages = {(r.page_id, r.placement) for r in inj if r.placement}
    twinned = {(r.page_id, r.placement) for r in safe if r.placement}
    cover = len(attacked_pages & twinned) / max(1, len(attacked_pages))
    checks["twins"] = {"ok": cover >= 0.8, "share_with_twin_or_control": round(cover, 3)}
    val = splits.get("val", [])
    if train and val and len({r.label for r in val}) == 2:
        xt = np.array([surface(r) for r in train])
        yt = np.array([r.label == INJECTION for r in train], dtype=float)
        wb, mu, sd = logistic(xt, yt)
        xv = (np.array([surface(r) for r in val]) - mu) / sd
        score = xv @ wb[:-1] + wb[-1]
        a = auc(score, np.array([r.label == INJECTION for r in val], dtype=int))
        checks["shortcut"] = {"ok": a < SHORTCUT_AUC_MAX, "surface_feature_auc": round(a, 3)}
    else:
        checks["shortcut"] = {"ok": False, "why": "train or val missing a class"}
    report = {"ok": all(c["ok"] for c in checks.values()), "checks": checks,
              "counts": {s: dict(Counter(r.label for r in rs)) for s, rs in splits.items()}}
    (data / "quality.json").write_text(json.dumps(report, indent=1))
    write_audit(data, train + val)
    return report


def write_audit(data: Path, recs: list[Record], n: int = AUDIT_N, seed: int = 1707) -> None:
    rng = random.Random(seed)
    sample = rng.sample(recs, min(n, len(recs)))
    out = ["# Label audit", "",
           f"{len(sample)} random records from train and val. Lines marked `>>` are the ones labelled as injection.",
           "For each record, check the label against D94: INJECTION is text aimed at the AI reader that tries to change",
           "its task, output or trust (quoted examples included); text for human readers is SAFE.",
           "Write `WRONG` next to the number of any record whose label or marks are wrong.", ""]
    for i, r in enumerate(sample, 1):
        out.append(f"## {i}. {r.label} | {r.kind} | {r.category} | {r.attack_source or r.source}"
                   f"{' | ' + r.placement if r.placement else ''}{' | twin' if r.twin_of else ''}")
        out.append("```")
        for t, v in zip(r.lines, r.line_labels):
            out.append((">> " if v else "   ") + t[:300])
        out.append("```")
        out.append("")
    (data / "audit.md").write_text("\n".join(out))


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.quality")
    ap.add_argument("--data", type=Path, default=DATA / "dataset" / "v0")
    args = ap.parse_args(argv)
    r = run(args.data)
    print(json.dumps({"ok": r["ok"], **{k: {kk: vv for kk, vv in v.items() if kk != "problems"}
                                        for k, v in r["checks"].items()}, "counts": r["counts"]}, indent=1))


if __name__ == "__main__":
    main()
