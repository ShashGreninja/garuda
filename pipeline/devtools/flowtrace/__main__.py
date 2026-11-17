"""Read a flowtrace run.

    FLOWTRACE=1 <your wallet command>                      # a real run writes the trace
    uv run python -m pipeline.devtools.flowtrace            # report of the latest run (HTML), path printed
    uv run python -m pipeline.devtools.flowtrace --open     # ... and open it in the browser
    uv run python -m pipeline.devtools.flowtrace --follow   # watch the run live in this terminal
    uv run python -m pipeline.devtools.flowtrace --term     # print the latest run in the terminal
    uv run python -m pipeline.devtools.flowtrace list       # all runs
    uv run python -m pipeline.devtools.flowtrace FILE       # a given run (or `-n 2` for the one before the latest)
"""
from __future__ import annotations

import argparse
import sys
import webbrowser
from pathlib import Path

from . import view


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog="python -m pipeline.devtools.flowtrace", description="Read a flowtrace run")
    ap.add_argument("what", nargs="?", help="`list`, or a trace file (default: the latest run)")
    ap.add_argument("-n", type=int, default=1, help="1 = latest run, 2 = the one before, ...")
    ap.add_argument("--open", action="store_true", help="open the HTML report in the browser")
    ap.add_argument("--term", action="store_true", help="print the run in the terminal instead of writing HTML")
    ap.add_argument("--follow", action="store_true", help="print events live as the wallet writes them")
    ap.add_argument("--full", action="store_true", help="don't shorten long payloads in the terminal")
    args = ap.parse_args(argv)

    all_runs = view.runs()
    if args.what == "list":
        for p in all_runs:
            print(p)
        if not all_runs:
            print(f"No runs in {view.trace_dir()}. Start the wallet with FLOWTRACE=1.")
        return 0
    if args.what and args.what != "list":
        path = Path(args.what)
    elif len(all_runs) >= args.n:
        path = all_runs[-args.n]
    else:
        print(f"No runs in {view.trace_dir()}. Start the wallet with FLOWTRACE=1 (dev mode), use it, then run this again.",
              file=sys.stderr)
        return 1
    if args.follow:
        view.follow(path, full=args.full)
        return 0
    events = view.load(path)
    if args.term:
        for e in events:
            view.print_event(e, full=args.full)
        return 0
    out = path.with_suffix(".html")
    out.write_text(view.render_html(events, title=f"Flow trace · {path.stem}"), encoding="utf-8")
    out.chmod(0o600)
    print(out)
    if args.open:
        webbrowser.open(out.as_uri())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
