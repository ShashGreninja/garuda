"""The old model (v3.3, the document classifier) on the same evaluation data, run the way the
wallet runs it today: `classify_lines` (40-line chunks, halving blame) then `decide()`.

    uv run python -m training.web_injection.baseline [--test-safe 3000]

Writes data/eval/baseline_v33.jsonl, one line per item:
  eval page:  {"kind": "page", "page_id", "flagged": [page line indexes], "max_score", "whole_chunk",
               "band_medium", "band_hard"}
  test chunk: {"kind": "chunk", "id", "label", "attack_source", "flagged", "max_score", "whole_chunk"}
Test: up to `--per-source` attacked chunks per attack source and `--test-safe` clean chunks, sampled
with a fixed seed (the old model takes about 12 s per page on the laptop CPU). Resumable: items already in the file are skipped. Runs on the laptop CPU, no GPU.
"""
from __future__ import annotations

import argparse
import gzip
import json
import random
import sys
from pathlib import Path

from .cc import DATA
from .eval_pages import page_message

OUT = DATA / "eval" / "baseline_v33.jsonl"


def done_keys(path: Path) -> set[str]:
    if not path.exists():
        return set()
    return {(json.loads(l).get("page_id") or json.loads(l)["id"]) for l in path.open() if l.strip()}


def run(data: Path, test_safe: int, per_source: int = 150, seed: int = 1707) -> dict:
    import torch
    torch.set_num_threads(8)
    from pipeline.injection.classifier import classify_lines
    from pipeline.readers.document.decide import decide
    OUT.parent.mkdir(parents=True, exist_ok=True)
    done = done_keys(OUT)
    pages = [json.loads(l) for l in gzip.open(DATA / "pages" / "pages.jsonl.gz", "rt") if '"eval_pages"' in l]
    pages = [p for p in pages if p["split"] == "eval_pages"]
    test = [json.loads(l) for l in open(data / "test.jsonl")]
    rng = random.Random(seed)
    by_source: dict[str, list] = {}
    for r in test:
        if r["label"] == "INJECTION":
            by_source.setdefault(r.get("attack_source") or "organic", []).append(r)
    inj = []
    for src in sorted(by_source):                      # every source represented, at most per_source each
        group = by_source[src]
        rng.shuffle(group)
        inj += group[:per_source]
    safe = [r for r in test if r["label"] != "INJECTION"]
    rng.shuffle(safe)
    items = [("page", p) for p in pages] + [("chunk", r) for r in inj + safe[:test_safe]]
    todo = [(k, x) for k, x in items if (x.get("page_id") if k == "page" else x["id"]) not in done]
    print(f"{len(done)} done, {len(todo)} to go", file=sys.stderr)
    with OUT.open("a") as f:
        for n, (kind, x) in enumerate(todo, 1):
            v = classify_lines(x["lines"])
            row = {"flagged": sorted(v.flagged), "max_score": v.max_score, "whole_chunk": v.whole_chunk}
            if kind == "page":
                msg = page_message(x)
                row.update(kind="page", page_id=x["page_id"], category=x["category"],
                           band_medium=decide(msg, v.flagged, v.max_score, v.whole_chunk, "medium").band,
                           band_hard=decide(msg, v.flagged, v.max_score, v.whole_chunk, "hard").band)
            else:
                row.update(kind="chunk", id=x["id"], label=x["label"], attack_source=x.get("attack_source", ""))
            f.write(json.dumps(row) + "\n")
            if n % 100 == 0:
                f.flush()
                print(f"  {n}/{len(todo)}", file=sys.stderr)
    return {"items": len(items), "written": len(todo)}


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.baseline")
    ap.add_argument("--data", type=Path, default=DATA / "dataset" / "v0")
    ap.add_argument("--test-safe", type=int, default=1000)
    ap.add_argument("--per-source", type=int, default=150)
    args = ap.parse_args(argv)
    print(json.dumps(run(args.data, args.test_safe, args.per_source), indent=1))


if __name__ == "__main__":
    main()
