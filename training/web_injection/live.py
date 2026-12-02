"""Live crawl of crypto pages through the wallet's real path (step 4).

    uv run python -m training.web_injection.live [--pages 1500]
    uv run python -m training.web_injection.build_pages --raw data/live/raw --out data/live/pages \\
        --source live --licence live-crawl

URLs: every host in seeds/crypto_domains.txt (its home page), then the crypto candidates from
Common Crawl (data/cc/candidates.jsonl) fetched again today, round-robin across hosts, up to
--pages. Each page goes through the wallet's own `safe_fetch` (HTTPS, public addresses, same
site, size and time caps) and `browser.render` (page JS off, stylesheets and images through
`safe_fetch`), so hidden text is marked exactly as in the wallet. No OCR (it is slow; image
text is covered by generated `image_text` attacks).

Polite: robots.txt is honoured (a site that can't serve one is crawled), one page at a time,
at least PER_HOST_GAP_S seconds between two pages of the same host, a generic user agent
(CRAWL_USER_AGENT, set on the wallet's fetcher for this process only: the wallet's own one
names the project).
Writes data/live/raw/crypto.<run time>.jsonl.gz, one part per run, with the rendered lines
already in each record; a new run skips every URL already in any part.
"""
from __future__ import annotations

import argparse
import gzip
import json
import sys
import time
import urllib.robotparser
from collections import defaultdict, deque
from pathlib import Path
from urllib.parse import urlsplit

import httpx

import pipeline.readers.web.fetch as wallet_fetch
from pipeline.readers.web.browser import BrowserUnavailable, ensure_installed, render
from pipeline.readers.web.fetch import PAGE_POLICY, FetchError, safe_fetch
from pipeline.readers.web.page import page_lines

from .build_pages import crypto_hosts
from .cc import DATA, page_id
from .preprocess import https_url, model_text

LIVE = DATA / "live"
PER_HOST_GAP_S = 5.0
# A generic user agent: the wallet's own one names the project, and outside sites should not be
# told it (decided 2026-11-30). Set on the wallet's fetcher for this process only.
CRAWL_USER_AGENT = "Mozilla/5.0 (compatible; web-research-crawler/0.1)"


class Robots:
    def __init__(self):
        self.cache: dict[str, urllib.robotparser.RobotFileParser | None] = {}

    def allowed(self, url: str) -> bool:
        host = urlsplit(url).hostname or ""
        if host not in self.cache:
            rp = urllib.robotparser.RobotFileParser()
            try:
                r = httpx.get(f"https://{host}/robots.txt", headers={"User-Agent": CRAWL_USER_AGENT}, timeout=10,
                              follow_redirects=True)
                rp.parse(r.text.splitlines() if r.status_code == 200 else [])
            except httpx.HTTPError:
                rp.parse([])
            self.cache[host] = rp
        rp = self.cache[host]
        return rp.can_fetch(CRAWL_USER_AGENT, url) if rp else True


def url_plan(limit: int) -> list[str]:
    hosts = sorted(crypto_hosts())
    per_host: dict[str, deque] = defaultdict(deque)
    for h in hosts:
        per_host[h].append(f"https://{h}/")
    cand = DATA / "cc" / "candidates.jsonl"
    if cand.exists():
        for line in cand.open():
            c = json.loads(line)
            if c["category"] == "crypto":
                host = (urlsplit(c["url"]).hostname or "").lower()
                key = next((h for h in hosts if host == h or host.endswith("." + h)), host)
                per_host[key].append(https_url(c["url"]))
    out, seen = [], set()
    while len(out) < limit and any(per_host.values()):
        for h in list(per_host):
            if per_host[h]:
                u = per_host[h].popleft()
                if u not in seen:
                    seen.add(u)
                    out.append(u)
    return out[:limit]


def crawl(limit: int, out_dir: Path) -> dict:
    wallet_fetch.USER_AGENT = CRAWL_USER_AGENT     # safe_fetch reads it at call time
    ensure_installed(lambda m: print(m, file=sys.stderr))
    out_dir.mkdir(parents=True, exist_ok=True)
    done: set[str] = set()
    for part in out_dir.glob("*.jsonl.gz"):
        try:
            with gzip.open(part, "rt") as f:
                for line in f:
                    if line.strip():
                        r = json.loads(line)
                        done |= {r["url"], r.get("requested", r["url"])}
        except (EOFError, OSError):
            pass                                   # a run cut off mid-write: what was read counts
    # each run writes its own part, so a run cut off mid-write can't spoil earlier parts
    out_path = out_dir / f"crypto.{time.strftime('%Y%m%d-%H%M%S')}.jsonl.gz"
    robots = Robots()
    last: dict[str, float] = {}
    stats = defaultdict(int)
    todo = [u for u in url_plan(limit) if u not in done]
    print(f"{len(done)} done, {len(todo)} to go", file=sys.stderr)
    with gzip.open(out_path, "at", encoding="utf-8") as f:
        for i, url in enumerate(todo, 1):
            host = urlsplit(url).hostname or ""
            if not robots.allowed(url):
                stats["robots_disallowed"] += 1
                continue
            wait = PER_HOST_GAP_S - (time.time() - last.get(host, 0))
            if wait > 0:
                time.sleep(wait)
            last[host] = time.time()
            try:
                page = safe_fetch(url, PAGE_POLICY)
                rendered = render(page)
                pl = page_lines(rendered, page.final_url, host, ocr=None)
            except (FetchError, ValueError) as exc:
                stats[f"fetch_error:{type(exc).__name__}"] += 1
                continue
            except BrowserUnavailable as exc:
                stats["browser_error"] += 1
                print(f"browser: {exc}", file=sys.stderr)
                continue
            lines = [model_text(ln.content) for ln in pl.msg.lines]
            rec = {"page_id": page_id(page.final_url), "url": page.final_url, "requested": url, "category": "crypto",
                   "crawl": "live",
                   "found_by": "live", "lines": lines, "tags": [str(ln.tag) for ln in pl.msg.lines],
                   "fetched": int(time.time())}
            f.write(json.dumps(rec, ensure_ascii=False) + "\n")
            stats["ok"] += 1
            if i % 50 == 0:
                f.flush()
                print(f"  {i}/{len(todo)} {dict(stats)}", file=sys.stderr)
    return dict(stats)


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.live")
    ap.add_argument("--pages", type=int, default=1500)
    ap.add_argument("--out", type=Path, default=LIVE / "raw", help="folder for the run's part file")
    args = ap.parse_args(argv)
    print(json.dumps(crawl(args.pages, args.out), indent=1))


if __name__ == "__main__":
    main()
