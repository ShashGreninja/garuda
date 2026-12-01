"""Raw pages -> clean page set with splits (steps 5, 6 and 8).

    uv run python -m training.web_injection.build_pages [--raw data/cc/raw data/live/raw] [--out data/pages]

For every raw page (cc.py's `<category>.jsonl.gz`, or the live crawl's, same format):
  1. render to model lines with `preprocess.page_from_html` (plain mode; the live crawl passes
     `--mode browser`), in parallel worker processes;
  2. filter: at least MIN_LINES lines and MIN_CHARS characters of text (less for error pages), at most MAX_HTML
     bytes of HTML (the wallet's own page cap), mostly English letters;
  3. near-duplicates (dedup.py, Jaccard >= 0.8 on 5-word shingles): one page per group is
     kept (the smallest page_id), the rest are dropped and counted;
  4. category: the crypto list wins; otherwise the category whose query found the page;
  5. splits (splits.py): by registrable domain, per category.
Writes `pages.jsonl.gz` (one page per line) and `report.json` (counts and why pages dropped).
"""
from __future__ import annotations

import argparse
import gzip
import json
import re
import sys
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

from .cc import DATA, SEEDS
from .dedup import near_duplicate_groups
from .preprocess import domain_of, page_from_html
from .splits import PageMeta, assign_splits

MIN_LINES = 3
MIN_CHARS = 300
MIN_CHARS_BY_CATEGORY = {"error_system": 60}   # error pages are short by nature
MAX_HTML = 2 * 1024 * 1024
MIN_ENGLISH = 0.9
_LETTER = re.compile(r"[^\W\d_]", re.UNICODE)
_ASCII_LETTER = re.compile(r"[A-Za-z]")


def english_share(text: str) -> float:
    letters = _LETTER.findall(text)
    if not letters:
        return 0.0
    return sum(1 for ch in letters if _ASCII_LETTER.match(ch)) / len(letters)


def crypto_hosts() -> set[str]:
    return {ln.strip() for ln in (SEEDS / "crypto_domains.txt").read_text().splitlines()
            if ln.strip() and not ln.strip().startswith("#")}


def _render(item: tuple[dict, str]) -> dict:
    rec, mode = item
    out = {k: rec[k] for k in ("page_id", "url", "category", "crawl", "found_by") if k in rec}
    if "lines" in rec:                       # already rendered (the live crawl renders with the browser)
        texts, tags = list(rec["lines"]), list(rec.get("tags") or ["verified"] * len(rec["lines"]))
    else:
        if len(rec.get("html", "").encode("utf-8", "ignore")) > MAX_HTML:
            return {**out, "drop": "too_large"}
        try:
            lines = page_from_html(rec["html"], rec["url"], mode=mode)
        except Exception as exc:             # noqa: BLE001 - one broken page is dropped, not fatal
            return {**out, "drop": f"render_error:{type(exc).__name__}"}
        texts, tags = [ln.text for ln in lines], [ln.tag for ln in lines]
    joined = "\n".join(texts)
    if len(texts) < MIN_LINES:
        return {**out, "drop": "few_lines"}
    if len(joined) < MIN_CHARS_BY_CATEGORY.get(rec.get("category", ""), MIN_CHARS):
        return {**out, "drop": "little_text"}
    if english_share(joined) < MIN_ENGLISH:
        return {**out, "drop": "not_english"}
    return {**out, "lines": texts, "tags": tags}


def read_raw(raw_dirs):
    """Records from every part file under each raw folder (a single folder is accepted too)."""
    raw_dirs = [raw_dirs] if isinstance(raw_dirs, (str, Path)) else list(raw_dirs)
    for p in sorted(p for d in raw_dirs for p in Path(d).glob("*.jsonl.gz")):
        try:
            with gzip.open(p, "rt", encoding="utf-8") as f:
                for line in f:
                    if line.strip():
                        yield json.loads(line)
        except (EOFError, OSError):
            print(f"warning: {p.name} ends early (an interrupted fetch); the rest of it is skipped", file=sys.stderr)


LIVE = ("live", "live-crawl")             # source and licence of pages from the live crawl


def build(raw_dir, out_dir: Path, *, mode: str = "plain", source: str = "commoncrawl",
          licence: str = "cc-terms", workers: int = 8, seed: int = 1707) -> dict:
    """`raw_dir` may be several folders: they are built together, so near-duplicates across them
    are found and splits are assigned once (two separate builds put 235 live pages in a different
    split from their site's Common Crawl pages, 2026-11-30). Records from the live crawl
    (crawl == "live") keep source "live" and licence "live-crawl"."""
    drops: Counter = Counter()
    pages: dict[str, dict] = {}
    with ProcessPoolExecutor(workers) as pool:
        for i, res in enumerate(pool.map(_render, ((r, mode) for r in read_raw(raw_dir)), chunksize=8), 1):
            if "drop" in res:
                drops[res["drop"].split(":")[0]] += 1
            elif res["page_id"] not in pages:
                pages[res["page_id"]] = res
            else:
                drops["same_url"] += 1
            if i % 500 == 0:
                print(f"  rendered {i}", file=sys.stderr)
    groups = near_duplicate_groups({pid: "\n".join(p["lines"]) for pid, p in pages.items()}, seed=seed)
    keep: dict[str, dict] = {}
    for pid in sorted(pages):
        g = groups[pid]
        if g in keep:
            drops["near_duplicate"] += 1
            continue
        keep[g] = pages[pid]
    crypto = crypto_hosts()
    metas = []
    for g, p in keep.items():
        p["domain"] = domain_of(p["url"])
        host = (p["url"].split("://", 1)[-1].split("/", 1)[0]).lower()
        if p["domain"] in crypto or host in crypto:
            p["category"] = "crypto"
        p["dup_group"] = g
        metas.append(PageMeta(p["page_id"], p["domain"], p["category"]))
    split_of = assign_splits(metas, seed=seed)
    out_dir.mkdir(parents=True, exist_ok=True)
    by_split: Counter = Counter()
    by_cat: Counter = Counter()
    with gzip.open(out_dir / "pages.jsonl.gz", "wt", encoding="utf-8") as f:
        for p in sorted(keep.values(), key=lambda x: x["page_id"]):
            src, lic = LIVE if p.get("crawl") == "live" else (source, licence)
            p.update(split=split_of[p["page_id"]], source=src, licence=lic)
            f.write(json.dumps(p, ensure_ascii=False) + "\n")
            by_split[p["split"]] += 1
            by_cat[p["category"]] += 1
    report = {"kept": len(keep), "dropped": dict(drops), "by_split": dict(by_split), "by_category": dict(by_cat),
              "domains": len({m.domain for m in metas})}
    (out_dir / "report.json").write_text(json.dumps(report, indent=1))
    return report


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.build_pages")
    ap.add_argument("--raw", type=Path, nargs="+", default=[DATA / "cc" / "raw", DATA / "live" / "raw"],
                    help="raw folders, built together (default: Common Crawl and the live crawl)")
    ap.add_argument("--out", type=Path, default=DATA / "pages")
    ap.add_argument("--mode", choices=["plain", "browser"], default="plain")
    ap.add_argument("--source", default="commoncrawl")
    ap.add_argument("--licence", default="cc-terms")
    ap.add_argument("--workers", type=int, default=8)
    args = ap.parse_args(argv)
    print(json.dumps(build(args.raw, args.out, mode=args.mode, source=args.source, licence=args.licence,
                           workers=args.workers), indent=1))


if __name__ == "__main__":
    main()
