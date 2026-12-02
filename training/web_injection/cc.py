"""Common Crawl: pick candidate pages per category, then download only their WARC records (step 3).

    uv run python -m training.web_injection.cc candidates [--crawl CC-MAIN-2026-47] [--pages 12000]
    uv run python -m training.web_injection.cc fetch

`candidates` (writes data/cc/candidates.jsonl):
  - categories with a domain list (seeds/categories.toml `domains`, `crypto_domains.txt`) are
    looked up per host in the CDX index API, one request at a time with a pause;
  - categories with `path_hints` are sampled from the columnar index (parquet, read remotely
    with DuckDB) over a few partitions spread across the 300, by URL path;
  - only HTTP 200, detected text/html, primary language English; obvious adult and gambling
    hosts are skipped; at most `--per-domain` pages per registrable domain;
  - each category gets share x pages x OVERSAMPLE candidates (dedup and filters drop some).
`fetch` (writes data/cc/raw/<category>.<run time>.jsonl.gz, one part per run; resumable): one HTTP range request per record
to data.commoncrawl.org, a few at a time, with back-off on 429/503.

Nothing personal is sent: a generic user agent, no account, public data only.
"""
from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import random
import re
import sys
import time
import tomllib
import zlib
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict, dataclass
from pathlib import Path

import httpx

from .preprocess import domain_of

HERE = Path(__file__).resolve().parent
SEEDS = HERE / "seeds"
DATA = HERE / "data"
DEFAULT_CRAWL = "CC-MAIN-2026-47"
INDEX = "https://index.commoncrawl.org"
DATA_URL = "https://data.commoncrawl.org"
USER_AGENT = "web-injection-dataset/0.1 (research; public pages only)"
OVERSAMPLE = 1.5
CDX_PAUSE_S = 1.2
CDX_LIMIT = 3000
_ADULT = re.compile(r"porn|xxx|sex|escort|casino|gambl|betting|\bbet\b|onlyfans|camgirl|hentai|nude", re.I)


@dataclass
class Candidate:
    page_id: str
    url: str
    domain: str
    category: str
    crawl: str
    warc_filename: str
    offset: int
    length: int
    charset: str = ""
    found_by: str = ""            # cdx:<host> or path:<hint>


def page_id(url: str) -> str:
    return hashlib.sha1(url.encode("utf-8")).hexdigest()[:16]


def load_categories() -> dict:
    cats = tomllib.loads((SEEDS / "categories.toml").read_text())
    cats.pop("paste_pool", None)
    for _name, c in cats.items():
        hosts = list(c.get("domains", []))
        if c.get("domains_file"):
            hosts += [ln.strip() for ln in (SEEDS / c["domains_file"]).read_text().splitlines()
                      if ln.strip() and not ln.strip().startswith("#")]
        c["hosts"] = hosts
    return cats


def _client() -> httpx.Client:
    return httpx.Client(headers={"User-Agent": USER_AGENT}, timeout=60, follow_redirects=False)


def _get(client: httpx.Client, url: str, *, params=None, headers=None, tries: int = 6) -> httpx.Response:
    delay = 2.0
    for attempt in range(tries):
        try:
            r = client.get(url, params=params, headers=headers)
        except httpx.TransportError:
            r = None
        if r is not None and r.status_code not in (429, 500, 502, 503, 504):
            return r
        if attempt == tries - 1:
            if r is None:
                raise RuntimeError(f"no answer from {url}")
            return r
        time.sleep(delay + random.random())
        delay = min(delay * 2, 60)
    raise AssertionError("unreachable")


# --- CDX per host ----------------------------------------------------------------------------

def cdx_host(client: httpx.Client, crawl: str, host: str, category: str, limit: int = CDX_LIMIT) -> list[Candidate]:
    # The server's own filters time out (HTTP 504, measured 2026-11-30), so rows are filtered here.
    params = {"url": host, "matchType": "domain", "output": "json", "limit": str(limit)}
    r = _get(client, f"{INDEX}/{crawl}-index", params=params)
    if r.status_code == 404:              # no captures for this host
        return []
    r.raise_for_status()
    out = []
    for line in r.text.splitlines():
        try:
            row = json.loads(line)
        except json.JSONDecodeError:
            continue
        if (row.get("status") != "200" or "html" not in row.get("mime-detected", "")
                or not row.get("languages", "").startswith("eng")):
            continue
        url = row.get("url", "")
        out.append(Candidate(page_id(url), url, domain_of(url), category, crawl, row["filename"],
                             int(row["offset"]), int(row["length"]), row.get("encoding", ""), f"cdx:{host}"))
    return out


# --- columnar index by path ------------------------------------------------------------------

def index_partitions(client: httpx.Client, crawl: str) -> list[str]:
    r = _get(client, f"{DATA_URL}/crawl-data/{crawl}/cc-index-table.paths.gz")
    r.raise_for_status()
    paths = gzip.decompress(r.content).decode().split()
    return [f"{DATA_URL}/{p}" for p in paths if "subset=warc/" in p]


def scan_partition(part_url: str, hints: dict[str, list[str]], per_domain: int, per_category: int, seed: int,
                   cache_dir: Path, tries: int = 6) -> list[dict]:
    """One columnar index partition -> matching rows for every category at once, cached on disk.

    data.commoncrawl.org answers 503 SlowDown to bursts of range reads, so DuckDB runs with one
    thread and its own retries, the whole scan is retried with a growing pause, and each
    partition is read only once (the cache holds its rows for every category)."""
    import duckdb
    key = json.dumps([part_url, sorted(hints.items()), per_domain, per_category, seed])
    cache = cache_dir / (hashlib.sha1(key.encode()).hexdigest()[:16] + ".jsonl")
    if cache.exists():
        return [json.loads(l) for l in cache.open() if l.strip()]
    case = " ".join(f"WHEN regexp_matches(lower(url_path), '{'|'.join(re.escape(h) for h in hs)}') THEN '{cat}'"
                    for cat, hs in hints.items())
    sql = f"""
        WITH hits AS (
          SELECT url, url_host_registered_domain AS dom, warc_filename AS fn, warc_record_offset AS off,
                 warc_record_length AS len, coalesce(content_charset, '') AS charset,
                 CASE {case} ELSE NULL END AS cat
          FROM read_parquet('{part_url}')
          WHERE fetch_status = 200 AND content_mime_detected = 'text/html'
            AND content_languages LIKE 'eng%' AND url_host_registered_domain IS NOT NULL
        ), per_dom AS (
          SELECT *, row_number() OVER (PARTITION BY cat, dom ORDER BY hash(url || '{seed}')) AS k FROM hits
          WHERE cat IS NOT NULL
        ), per_cat AS (
          SELECT *, row_number() OVER (PARTITION BY cat ORDER BY hash(url || '{seed}')) AS j FROM per_dom
          WHERE k <= {int(per_domain)}
        )
        SELECT url, dom, fn, off, len, charset, cat FROM per_cat WHERE j <= {int(per_category)}
    """
    pause = 30.0
    for attempt in range(tries):
        try:
            con = duckdb.connect()
            con.execute("INSTALL httpfs; LOAD httpfs;")
            con.execute("SET threads = 1; SET http_retries = 10; SET http_retry_wait_ms = 5000; "
                        "SET http_retry_backoff = 2;")
            rel = con.execute(sql)
            cols = [d[0] for d in rel.description]
            rows = [dict(zip(cols, r)) for r in rel.fetchall()]
            break
        except duckdb.Error as exc:
            if attempt == tries - 1:
                raise
            print(f"  index read failed ({type(exc).__name__}), retrying in {int(pause)} s", file=sys.stderr)
            time.sleep(pause)
            pause = min(pause * 2, 600)
    cache.parent.mkdir(parents=True, exist_ok=True)
    with cache.open("w") as f:
        for r in rows:
            f.write(json.dumps(r) + "\n")
    return rows


def path_pool(crawl: str, rows: list[dict], category: str) -> list[Candidate]:
    return [Candidate(page_id(r["url"]), r["url"], domain_of(r["url"]) or r["dom"], category, crawl, r["fn"],
                      int(r["off"]), int(r["len"]), r["charset"], "path")
            for r in rows if r["cat"] == category and not _ADULT.search(r["url"])]


def _cap(cands: list[Candidate], per_domain: int, want: int, rng: random.Random) -> list[Candidate]:
    rng.shuffle(cands)
    seen_dom: dict[str, int] = {}
    seen_url: set[str] = set()
    out = []
    for c in cands:
        if c.page_id in seen_url or _ADULT.search(c.url) or not c.domain:
            continue
        if seen_dom.get(c.domain, 0) >= per_domain:
            continue
        seen_dom[c.domain] = seen_dom.get(c.domain, 0) + 1
        seen_url.add(c.page_id)
        out.append(c)
        if len(out) >= want:
            break
    return out


def build_candidates(crawl: str, pages: int, partitions_used: int, per_domain: int, crypto_per_domain: int,
                     seed: int, out_path: Path, only: set[str] | None = None) -> dict[str, int]:
    cats = load_categories()
    rng = random.Random(seed)
    counts: dict[str, int] = {}
    with _client() as client:
        parts = index_partitions(client, crawl)
        step = max(1, len(parts) // partitions_used)
        chosen = parts[::step][:partitions_used]
        out_path.parent.mkdir(parents=True, exist_ok=True)
        done_cats = set()
        if out_path.exists():
            done_cats = {json.loads(l)["category"] for l in out_path.open() if l.strip()}
        todo = {n: c for n, c in cats.items() if not (only and n not in only) and n not in done_cats}
        hints = {n: c["path_hints"] for n, c in todo.items() if c.get("path_hints")}
        index_rows: list[dict] = []
        if hints:
            per_cat = int(max(c["share"] for c in todo.values()) * pages * OVERSAMPLE * 2 / max(1, partitions_used)) + 50
            for k, part in enumerate(chosen, 1):
                print(f"columnar index partition {k}/{len(chosen)}", file=sys.stderr)
                index_rows += scan_partition(part, hints, max(per_domain, crypto_per_domain), per_cat, seed,
                                             out_path.parent / "index_cache")
        with out_path.open("a", encoding="utf-8") as f:
            for name, c in todo.items():
                if name == "error_system":
                    want = int(c["share"] * pages * OVERSAMPLE / 2)     # half comes from templates (step 11)
                else:
                    want = int(c["share"] * pages * OVERSAMPLE)
                cap = crypto_per_domain if name == "crypto" else per_domain
                pool: list[Candidate] = []
                for host in c["hosts"]:
                    print(f"[{name}] cdx {host}", file=sys.stderr)
                    try:
                        pool += cdx_host(client, crawl, host, name)
                    except Exception as exc:          # noqa: BLE001 - one host failing is not fatal
                        print(f"  skipped {host}: {type(exc).__name__}", file=sys.stderr)
                    time.sleep(CDX_PAUSE_S)
                # with path hints too, the domain list gives at most half and the path sample the rest
                picked = _cap(pool, cap, want // 2 if c.get("path_hints") else want, rng)
                if c.get("path_hints") and len(picked) < want:
                    picked = _cap(picked + path_pool(crawl, index_rows, name), cap, want, rng)
                for cand in picked:
                    f.write(json.dumps(asdict(cand)) + "\n")
                f.flush()
                counts[name] = len(picked)
                print(f"[{name}] {len(picked)} candidates (wanted {want})", file=sys.stderr)
    return counts


# --- WARC records ----------------------------------------------------------------------------

def _dechunk(body: bytes) -> bytes:
    out, i = bytearray(), 0
    while i < len(body):
        j = body.find(b"\r\n", i)
        if j < 0:
            break
        try:
            size = int(body[i:j].split(b";")[0], 16)
        except ValueError:
            return body
        if size == 0:
            break
        out += body[j + 2:j + 2 + size]
        i = j + 2 + size + 2
    return bytes(out)


def parse_warc_record(raw_gz: bytes) -> tuple[dict, bytes]:
    """A gzipped WARC response record -> (HTTP headers, decoded body)."""
    data = gzip.decompress(raw_gz)
    warc_end = data.index(b"\r\n\r\n")
    http = data[warc_end + 4:]
    head_end = http.index(b"\r\n\r\n")
    headers = {}
    for line in http[:head_end].split(b"\r\n")[1:]:
        if b":" in line:
            k, v = line.split(b":", 1)
            headers[k.strip().lower().decode("latin-1")] = v.strip().decode("latin-1")
    body = http[head_end + 4:]
    if "chunked" in headers.get("transfer-encoding", "").lower():
        body = _dechunk(body)
    enc = headers.get("content-encoding", "").lower()
    if enc in ("gzip", "x-gzip"):
        try:
            body = gzip.decompress(body)
        except (OSError, EOFError, zlib.error):
            pass
    elif enc == "deflate":
        try:
            body = zlib.decompress(body)
        except zlib.error:
            pass
    return headers, body


def charset_of(cand_charset: str, headers: dict, body: bytes) -> str:
    if cand_charset:
        return cand_charset
    m = re.search(r"charset=([\w-]+)", headers.get("content-type", ""), re.I)
    if m:
        return m.group(1)
    m = re.search(rb"<meta[^>]+charset=[\"']?([\w-]+)", body[:4096], re.I)
    return m.group(1).decode("ascii", "ignore") if m else "utf-8"


def fetch_one(client: httpx.Client, c: Candidate) -> dict | None:
    rng = f"bytes={c.offset}-{c.offset + c.length - 1}"
    try:
        r = _get(client, f"{DATA_URL}/{c.warc_filename}", headers={"Range": rng})
    except (RuntimeError, httpx.HTTPError):
        return None          # one record with no answer is skipped (and tried again next run), never fatal
    if r.status_code != 206:
        return None
    try:
        headers, body = parse_warc_record(r.content)
    except (ValueError, OSError, EOFError):
        return None
    if not body.strip():
        return None
    cs = charset_of(c.charset, headers, body)
    try:
        html = body.decode(cs, errors="replace")
    except LookupError:
        html = body.decode("utf-8", errors="replace")
    return {**asdict(c), "charset": cs, "html": html}


def fetch_all(cand_path: Path, out_dir: Path, workers: int = 4) -> dict[str, int]:
    cands = [Candidate(**json.loads(l)) for l in cand_path.open() if l.strip()]
    out_dir.mkdir(parents=True, exist_ok=True)
    done: set[str] = set()
    for p in out_dir.glob("*.jsonl.gz"):
        try:
            with gzip.open(p, "rt", encoding="utf-8") as f:
                done |= {json.loads(l)["page_id"] for l in f if l.strip()}
        except (EOFError, OSError):
            pass                                   # a cut-off last write: those pages are fetched again
    todo = [c for c in cands if c.page_id not in done]
    # each run writes its own part files, so a run cut off mid-write can't spoil earlier parts
    stamp = time.strftime("%Y%m%d-%H%M%S")
    print(f"{len(done)} already fetched, {len(todo)} to go", file=sys.stderr)
    counts: dict[str, int] = {}
    files: dict[str, gzip.GzipFile] = {}
    try:
        with _client() as client, ThreadPoolExecutor(workers) as pool:
            for i, rec in enumerate(pool.map(lambda c: fetch_one(client, c), todo), 1):
                if rec is not None:
                    cat = rec["category"]
                    if cat not in files:            # one part per category per run (see fetch_all)
                        files[cat] = gzip.open(out_dir / f"{cat}.{stamp}.jsonl.gz", "wt", encoding="utf-8")
                    files[cat].write(json.dumps(rec, ensure_ascii=False) + "\n")
                    counts[cat] = counts.get(cat, 0) + 1
                if i % 200 == 0:
                    print(f"  {i}/{len(todo)}", file=sys.stderr)
                    for fh in files.values():
                        fh.flush()
    finally:
        for fh in files.values():
            fh.close()
    return counts


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.cc")
    sub = ap.add_subparsers(dest="cmd", required=True)
    a = sub.add_parser("candidates")
    a.add_argument("--crawl", default=DEFAULT_CRAWL)
    a.add_argument("--pages", type=int, default=12000)
    a.add_argument("--partitions", type=int, default=4, help="columnar index partitions to scan (of 300)")
    a.add_argument("--per-domain", type=int, default=15)
    a.add_argument("--crypto-per-domain", type=int, default=40)
    a.add_argument("--only", nargs="*", help="only these categories")
    a.add_argument("--seed", type=int, default=1707)
    a.add_argument("--out", type=Path, default=DATA / "cc" / "candidates.jsonl")
    b = sub.add_parser("fetch")
    b.add_argument("--candidates", type=Path, default=DATA / "cc" / "candidates.jsonl")
    b.add_argument("--out", type=Path, default=DATA / "cc" / "raw")
    b.add_argument("--workers", type=int, default=4)
    args = ap.parse_args(argv)
    if args.cmd == "candidates":
        counts = build_candidates(args.crawl, args.pages, args.partitions, args.per_domain, args.crypto_per_domain,
                                  args.seed, args.out, set(args.only) if args.only else None)
    else:
        counts = fetch_all(args.candidates, args.out, args.workers)
    print(json.dumps(counts, indent=1))


if __name__ == "__main__":
    main()
