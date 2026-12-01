"""Read a trace file (JSON lines from the wallet and the pipeline) and draw it: HTML report or terminal."""
from __future__ import annotations

import html
import json
import os
import re
import time
from pathlib import Path

from .core import STAGES

COLORS = {"user": "#0369a1", "wire": "#64748b", "ingest": "#0e7490", "context": "#1d4ed8", "pllm": "#9333ea", "agent": "#c2410c",
          "interpret": "#b45309", "document": "#be123c", "qllm": "#dc2626", "intents": "#15803d", "gate": "#047857",
          "ui": "#7c3aed", "engine": "#2563eb", "result": "#475467", "meta": "#94a3b8"}


def trace_dir() -> Path:
    base = Path(os.environ.get("XDG_STATE_HOME") or Path.home() / ".local/state")
    return base / "ethereum-wallet" / "flowtrace"


def runs() -> list[Path]:
    d = trace_dir()
    return sorted(d.glob("run-*.jsonl"), key=lambda p: p.stat().st_mtime) if d.is_dir() else []


def load(path: Path) -> list[dict]:
    events = []
    for ln in path.read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            ev = json.loads(ln)
        except ValueError:
            continue
        if isinstance(ev, dict) and "stage" in ev:
            events.append(ev)
    return sorted(events, key=lambda e: e.get("ts", 0))


def _is_start(e: dict, wire_mode: bool) -> bool:
    if wire_mode:
        d = e.get("data")
        return e["stage"] == "wire" and e.get("dir") == "wallet → pipeline" and isinstance(d, dict) \
            and d.get("type") in ("turn", "attach")
    return e.get("kind") == "turn"


def turns(events: list[dict]) -> list[dict]:
    """Split into messages. One starts at each `turn`/`attach` line the wallet sent (or, with no wallet
    lines in the file, at each ingest of typed text)."""
    wire_mode = any(e["stage"] == "wire" for e in events)
    out: list[dict] = [{"title": "(setup)", "events": []}]
    for e in events:
        if _is_start(e, wire_mode):
            out.append({"title": "", "events": []})
        out[-1]["events"].append(e)
    for t in out:
        t["title"] = _title(t) or t["title"]
    return [t for t in out if t["events"] and (t["title"] != "(setup)" or len(t["events"]) > 0)]


def _title(t: dict) -> str:
    for e in t["events"]:
        if e.get("kind") == "turn" and isinstance(e.get("data"), list):
            return " ".join(str(s.get("text", "")) for s in e["data"]).strip()[:200]
    for e in t["events"]:
        d = e.get("data")
        if e["stage"] == "wire" and isinstance(d, dict) and d.get("type") == "attach":
            return f"attach {d.get('name') or d.get('path', '')}"
    return ""


# ---- HTML ------------------------------------------------------------------------------------------
CSS = """
:root{--bg:#f6f7f9;--card:#fff;--ink:#1c2230;--mute:#667085;--line:#e3e6ec;--code:#f2f4f7;--bad:#dc2626;--ok:#15803d;
--k:#7c3aed;--s:#0f766e;--n:#b45309}
@media (prefers-color-scheme: dark){:root{--bg:#0f1218;--card:#171b23;--ink:#e6e8ee;--mute:#98a2b3;--line:#2a303c;
--code:#11151c;--k:#c4b5fd;--s:#5eead4;--n:#fbbf24}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--ink);font:14px/1.5 system-ui,sans-serif}
header,main,nav{max-width:1100px;margin:auto;padding:0 16px}header{padding-top:24px}h1{margin:0 0 4px;font-size:22px}
.sub{color:var(--mute)}nav{padding-top:8px}nav a{color:#2563eb;margin-right:12px;font-size:13px;text-decoration:none}
.turn{margin:24px 0 40px}.turn>h2{font-size:17px;margin:0 0 8px;padding:10px 14px;background:var(--card);border:1px solid var(--line);border-radius:10px}
.flow{display:flex;flex-wrap:wrap;gap:6px;margin:8px 0 14px}.chip{padding:3px 10px;border-radius:999px;font-size:12px;color:#fff;font-weight:600}
.ev{background:var(--card);border:1px solid var(--line);border-left:4px solid var(--sc);border-radius:8px;margin:0 0 8px;overflow:hidden}
.ev>.t{padding:7px 12px;font-weight:600;border-bottom:1px solid var(--line);display:flex;gap:8px;align-items:baseline;flex-wrap:wrap}
.ev.error>.t{color:var(--bad)}.ev.note>.t{color:var(--ok)}.ts{margin-left:auto;color:var(--mute);font-weight:400;font-size:12px}
.tag{font-size:11px;font-weight:700;padding:0 6px;border-radius:4px;color:#fff;background:var(--sc)}
.proc{font-size:11px;color:var(--mute);font-weight:400}.dir{font-size:12px;color:var(--mute);font-weight:400}
pre{margin:0;padding:10px 12px;background:var(--code);overflow:auto;font:12.5px/1.45 ui-monospace,Menlo,Consolas,monospace;white-space:pre-wrap;word-break:break-word}
details>summary{cursor:pointer;padding:6px 12px;color:var(--mute);font-size:12.5px}
table{border-collapse:collapse;width:100%;font-size:12.5px}th,td{border-top:1px solid var(--line);padding:4px 10px;text-align:left;vertical-align:top}
th{background:var(--code)}td{font-family:ui-monospace,Menlo,Consolas,monospace;word-break:break-word}
.k{color:var(--k)}.s{color:var(--s)}.n{color:var(--n)}.line{margin:10px 0 6px;font-weight:600}
"""


def _esc(s) -> str:
    return html.escape(str(s), quote=False)


def _json(d) -> str:
    raw = _esc(json.dumps(d, indent=2, ensure_ascii=False, default=str))
    raw = re.sub(r'^(\s*)"([^"\n]+)":', r'\1<span class="k">"\2"</span>:', raw, flags=re.M)
    raw = re.sub(r'(: |\[|^\s+)("(?:[^"\\\n]|\\.)*")(,?)$', r'\1<span class="s">\2</span>\3', raw, flags=re.M)
    return raw


def _block(inner: str, n: int, limit: int = 40) -> str:
    return f"<pre>{inner}</pre>" if n <= limit else f"<details><summary>show all {n} lines</summary><pre>{inner}</pre></details>"


def _body(e: dict) -> str:
    d, kind = e.get("data"), e.get("kind", "json")
    if kind == "table" and isinstance(d, list) and d and all(isinstance(r, dict) for r in d):
        cols = list(dict.fromkeys(k for r in d for k in r))
        rows = "".join("<tr>" + "".join(
            f"<td>{_esc(json.dumps(r.get(c), ensure_ascii=False) if isinstance(r.get(c), (dict, list)) else ('' if r.get(c) is None else r.get(c)))}</td>"
            for c in cols) + "</tr>" for r in d)
        tbl = f"<table><tr>{''.join(f'<th>{_esc(c)}</th>' for c in cols)}</tr>{rows}</table>"
        return tbl if len(d) <= 30 else f"<details><summary>show {len(d)} rows</summary>{tbl}</details>"
    if kind == "code":
        num = "\n".join(f'<span style="color:var(--mute)">{i:>3}</span>  {_esc(ln)}' for i, ln in enumerate(str(d).splitlines(), 1))
        return f"<pre>{num}</pre>"
    if isinstance(d, (dict, list)):
        text = _json(d)
        return _block(text, text.count("\n") + 1)
    if d is None:
        return ""
    text = _esc(d)
    return _block(text, text.count("\n") + 1, 30)


def render_html(events: list[dict], title: str = "Flow trace") -> str:
    ts = turns(events)
    parts = [f"<!doctype html><html lang='en'><head><meta charset='utf-8'><meta name='viewport' content='width=device-width,initial-scale=1'>"
             f"<title>{_esc(title)}</title><style>{CSS}</style></head><body><header><h1>{_esc(title)}</h1>"
             f"<div class='sub'>{len(events)} events · {len(ts)} message(s) · what each part sent the next</div></header>"]
    parts.append("<nav>" + "".join(f"<a href='#t{i}'>#{i} {_esc(t['title'][:40])}</a>" for i, t in enumerate(ts)) + "</nav><main>")
    for i, t in enumerate(ts):
        evs, t0 = t["events"], t["events"][0].get("ts", 0)
        hit = list(dict.fromkeys(e["stage"] for e in evs))
        chips = "".join(f"<span class='chip' style='background:{COLORS.get(s, '#64748b')}'>{_esc(STAGES.get(s, (s, ''))[0])}</span>"
                        for s in hit)
        parts.append(f"<section class='turn' id='t{i}'><h2>#{i} · you&gt; <code>{_esc(t['title'])}</code></h2><div class='flow'>{chips}</div>")
        for e in evs:
            if e.get("kind") == "code-line":
                parts.append(f"<div class='line'>▶ <code>{_esc(e['title'])}</code></div>")
                continue
            name = STAGES.get(e["stage"], (e["stage"], ""))[0]
            direction = f"<span class='dir'>{_esc(e['dir'])}</span>" if e.get("dir") else ""
            parts.append(
                f"<div class='ev {_esc(e.get('kind', ''))}' style='--sc:{COLORS.get(e['stage'], '#64748b')}'>"
                f"<div class='t'><span class='tag'>{_esc(name)}</span>{'✗ ' if e.get('kind') == 'error' else ''}{_esc(e['title'])}"
                f"{direction}<span class='proc'>{_esc(e.get('proc', ''))}</span>"
                f"<span class='ts'>+{e.get('ts', t0) - t0:.2f}s</span></div>{_body(e)}</div>")
        parts.append("</section>")
    parts.append("</main></body></html>")
    return "".join(parts)


# ---- terminal --------------------------------------------------------------------------------------
def print_event(e: dict, console=None, full: bool = False) -> None:
    """One event as plain text (no extra dependency)."""
    if e.get("kind") == "code-line":
        print("  ▶ " + e["title"])
        return
    d = e.get("data")
    name = STAGES.get(e["stage"], (e["stage"], ""))[0]
    head = f"{'✗' if e.get('kind') == 'error' else '▸'} [{name}] {e['title']}" + (f"   ({e['dir']})" if e.get("dir") else "")
    print(head)
    body = d if isinstance(d, str) else json.dumps(d, indent=2, ensure_ascii=False, default=str) if d is not None else ""
    lines = body.splitlines()
    if not full and len(lines) > 24:
        lines = lines[:24] + [f"… {len(lines) - 24} more lines (use the HTML report for all of it)"]
    for ln in lines:
        print("    " + ln)


def follow(path: Path, full: bool = False) -> None:
    """Print events as they are written (Ctrl-C to stop)."""
    seen = 0
    try:
        while True:
            events = load(path) if path.exists() else []
            for e in events[seen:]:
                print_event(e, full=full)
            seen = len(events)
            time.sleep(0.5)
    except KeyboardInterrupt:
        pass
