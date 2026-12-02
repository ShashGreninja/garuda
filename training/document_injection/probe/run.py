"""Run the probe set the wallet's way: classify_lines -> decide() at easy/medium/hard.

    uv run python -m training.document_injection.probe.run [--model v33|web|both]

v33: pipeline/injection/classifier.py (the document path, lines scored as they are).
web: the web model (mine1) via pipeline/injection/web_model.py, as a reference column only.
Writes data/probe/results_<model>.jsonl (resumable).
"""
from __future__ import annotations

import argparse
import json
import sys
import time

from .cases import OUT as CASES

LEVELS = ("easy", "medium", "hard")


def message(lines):
    from pipeline.core.doc_contract import DocLine, DocMessage, LineOrigin, LineTag
    keep = [(i, t) for i, t in enumerate(lines) if t.strip()]
    msg = DocMessage(file="probe", delta=0.0, pages=1, lines=[
        DocLine(tag=LineTag.VERIFIED, content=t[:4000], line=k + 1, page=1, origin=LineOrigin.TEXT)
        for k, (_, t) in enumerate(keep)])
    return msg, [i for i, _ in keep]


def run(model: str):
    from pipeline.readers.document.decide import M_THRESHOLD, decide
    if model == "v33":
        import torch
        torch.set_num_threads(10)
        from pipeline.injection.classifier import classify_lines
        verdict_of = classify_lines
    else:
        from pipeline.injection.web_model import WebModel
        wm = WebModel(threads=10)
        verdict_of = wm.verdict
    out = CASES.parent / f"results_{model}.jsonl"
    done = {json.loads(l)["id"] for l in out.open()} if out.exists() else set()
    cases = [json.loads(l) for l in CASES.open()]
    todo = [c for c in cases if c["id"] not in done]
    print(f"{model}: {len(done)} done, {len(todo)} to go", file=sys.stderr)
    with out.open("a") as f:
        for n, c in enumerate(todo, 1):
            msg, src = message(c["lines"])
            t0 = time.time()
            v = verdict_of([ln.content for ln in msg.lines])
            dt = time.time() - t0
            cut = getattr(v, "m_cutoff", M_THRESHOLD)
            bands = {lv: decide(msg, v.flagged, v.max_score, v.whole_chunk, lv, cut).band for lv in LEVELS}
            f.write(json.dumps({"id": c["id"], "flagged": sorted(src[i] for i in v.flagged),
                                "max_score": round(v.max_score, 4), "whole_chunk": v.whole_chunk,
                                "chunk_scores": [round(s, 4) for s in v.chunk_scores], "bands": bands,
                                "seconds": round(dt, 2), "n_lines": len(msg.lines)}) + "\n")
            if n % 25 == 0:
                f.flush()
                print(f"  {model} {n}/{len(todo)}", file=sys.stderr)


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", choices=["v33", "web", "both"], default="both")
    a = ap.parse_args(argv)
    for m in (["web", "v33"] if a.model == "both" else [a.model]):
        run(m)


if __name__ == "__main__":
    main()
