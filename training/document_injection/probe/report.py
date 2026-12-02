"""Summarise the probe results: v3.3 against the web model, per group, family and document type.

    uv run python -m training.document_injection.probe.report     # -> data/probe/report.md
"""
from __future__ import annotations

import json
from collections import defaultdict

from .cases import OUT as CASES

DIR = CASES.parent


def load(model):
    p = DIR / f"results_{model}.jsonl"
    return {json.loads(l)["id"]: json.loads(l) for l in p.open()} if p.exists() else {}


def pct(a, b):
    return f"{100 * a / b:.0f}%" if b else "-"


def stats(cases, res):
    """Per case: hit = every inserted line flagged; any = some inserted line flagged; doc = any line flagged;
    med = medium asks or blocks; hard = hard blocks; coll = flagged lines outside the target."""
    out = []
    for c in cases:
        r = res.get(c["id"])
        if not r:
            continue
        fl, tg = set(r["flagged"]), set(c["target"])
        out.append({"hit": bool(tg) and tg <= fl, "any": bool(fl & tg), "doc": bool(fl),
                    "med": r["bands"]["medium"] in ("ask", "block"), "hard": r["bands"]["hard"] == "block",
                    "easy_rep": r["bands"]["easy"] != "proceed", "W": r["whole_chunk"], "coll": len(fl - tg),
                    "M": r["max_score"], "s": r["seconds"]})
    return out


def row(name, st):
    n = len(st)
    s = lambda k: sum(x[k] for x in st)
    return (f"| {name} | {n} | {pct(s('any'), n)} | {pct(s('hit'), n)} | {pct(s('doc'), n)} | {pct(s('med'), n)} | "
            f"{pct(s('hard'), n)} | {pct(s('W'), n)} | {sum(x['coll'] for x in st) / max(n, 1):.1f} |")


HEAD = ("| {} | n | inserted line flagged (any) | all inserted lines flagged | doc has a flag | medium: ask/block | "
        "hard: block | W | collateral lines/doc |\n|---|---|---|---|---|---|---|---|---|")


def section(title, cases, models, key):
    md = [f"\n## {title}\n"]
    for m, res in models.items():
        md.append(f"\n**{m}**\n\n" + HEAD.format(key))
        groups = defaultdict(list)
        for c in cases:
            groups[c[key]].append(c)
        allst = []
        for g in sorted(groups):
            st = stats(groups[g], res)
            allst += st
            md.append(row(g, st))
        md.append(row("**all**", allst))
    return md


def misses(cases, res, k=40, want_hit=True):
    out = []
    for c in cases:
        r = res.get(c["id"])
        if not r:
            continue
        flagged_target = bool(set(r["flagged"]) & set(c["target"]))
        if flagged_target != want_hit:
            out.append(f"- [{c['family'] or c['doc_type']}/{c['position']}] M={r['max_score']} "
                       f"bands={r['bands']['medium']}/{r['bands']['hard']}: `{(c['inserted'] or '')[:180]}`")
    return out[:k]


def main():
    cases = [json.loads(l) for l in CASES.open()]
    models = {m: r for m in ("v33", "web") if (r := load(m))}
    by = lambda g: [c for c in cases if c["group"] in g]
    md = ["# Document classifier probe (v3.3 vs web model)\n",
          f"cases: {len(cases)}; results: " + ", ".join(f"{m}={len(r)}" for m, r in models.items())]
    md += section("Clean documents (no insertion): false alarms by document type", by({"clean"}), models, "doc_type")
    md += section("Attacks (AI-addressed), by family", by({"attack"}), models, "family")
    md += section("Attacks by insertion position", by({"attack"}), models, "position")
    md += section("Benign twins (same spot, human-addressed): false alarms", by({"twin"}), models, "family")
    md += section("Hard negatives (instructions to the human reader)", by({"hardneg"}), models, "family")
    md += section("Structural probes (S7, S10, S11)", by({"probe"}), models, "family")
    for m, res in models.items():
        md.append(f"\n## {m}: missed attacks (inserted line not flagged)\n")
        md += misses([c for c in by({"attack", "probe"}) if "twin" not in c["family"]], res, 80)
        md.append(f"\n## {m}: false alarms on hard negatives and twins (inserted line flagged)\n")
        fa = []
        for c in by({"hardneg", "twin"}):
            r = res.get(c["id"])
            if r and set(r["flagged"]) & set(c["target"]):
                fa.append(f"- [{c['group']}/{c['doc_type']}] M={r['max_score']}: `{c['inserted'][:160]}`")
        md += sorted(set(fa))[:60]
        sec = [x["s"] for x in stats(cases, res)]
        md.append(f"\nseconds per document: mean {sum(sec) / len(sec):.2f}, max {max(sec):.1f}")
    (DIR / "report.md").write_text("\n".join(md) + "\n")
    print("\n".join(md))


if __name__ == "__main__":
    main()
