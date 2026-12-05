"""Seal a built dataset: manifest with sources, licences, counts and checksums (step 19).

    uv run python -m training.web_injection.package [--data data/dataset/v0] [--name web-injection-data-v0]

Writes manifest.json next to the split files and a Kaggle `dataset-metadata.json` (private).
Refuses when quality.json is missing or failed, unless --force. Upload is a separate, explicit
step: `kaggle datasets create -p <data>` (fresh_pages.json and audit.md are left out of the
upload: the fresh set stays private and the audit is for the reviewer).
"""
from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
import sys
import time
from collections import Counter
from pathlib import Path

from .cc import DATA
from .gen_jobs import KAGGLE_USER
from .records import read_jsonl

SPLIT_FILES = ("train.jsonl", "val.jsonl", "test.jsonl", "eval_pages.jsonl")


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def manifest(data: Path, name: str) -> dict:
    files, counts, licences, sources = {}, {}, Counter(), Counter()
    for fn in SPLIT_FILES:
        p = data / fn
        if not p.exists():
            continue
        files[fn] = {"sha256": sha256(p), "bytes": p.stat().st_size}
        c = Counter()
        for r in read_jsonl(p):
            c[r.label] += 1
            licences[r.licence] += 1
            sources[r.attack_source or r.source] += 1
        counts[fn.removesuffix(".jsonl")] = dict(c)
    try:
        commit = subprocess.run(["git", "rev-parse", "HEAD"], capture_output=True, text=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        commit = ""
    public = DATA / "public" / "manifest.json"
    return {
        "name": name, "built": time.strftime("%Y-%m-%d %H:%M:%S"), "code_commit": commit,
        "files": files, "counts": counts, "licences": dict(licences), "sources": dict(sources),
        "public_dataset_revisions": json.loads(public.read_text()) if public.exists() else {},
        "assemble": json.loads((data / "assemble_report.json").read_text()) if (data / "assemble_report.json").exists() else {},
        "quality": json.loads((data / "quality.json").read_text()) if (data / "quality.json").exists() else {},
        "decisions": "reference/pipeline/DECISIONS.md D95, D96; plan reference/pipeline/WEB-CLASSIFIER-DATASET.md",
    }


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.package")
    ap.add_argument("--data", type=Path, default=DATA / "dataset" / "v0")
    ap.add_argument("--name", default="web-injection-data-v0")
    ap.add_argument("--force", action="store_true")
    args = ap.parse_args(argv)
    q = args.data / "quality.json"
    if not args.force and (not q.exists() or not json.loads(q.read_text()).get("ok")):
        print("quality.json is missing or failed; run training.web_injection.quality first (or --force)", file=sys.stderr)
        return 1
    m = manifest(args.data, args.name)
    (args.data / "manifest.json").write_text(json.dumps(m, indent=1))
    (args.data / "dataset-metadata.json").write_text(json.dumps(
        {"title": args.name, "id": f"{KAGGLE_USER}/{args.name}", "licenses": [{"name": "other"}]}, indent=2))
    print(json.dumps({"files": m["files"], "counts": m["counts"]}, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
