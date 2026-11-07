"""CLI.

Extract a file or site to Markdown (the Q-LLM's input):

    python -m ingest samples/employees.pdf                       # Markdown to stdout
    python -m ingest https://example.org/page -o page.md         # ... or to a file
    python -m ingest samples/employees.pdf --format json         # everything, as JSON
    python -m ingest scan.pdf --force-ocr                        # OCR every page

Read a prompt, separating typed text (P-LLM) from pastes (Q-LLM files):

    python -m ingest prompt                       # interactive; paste something big, press Enter
    python -m ingest prompt --paste-lines 3 --out-dir pastes --paste-format txt
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from . import FetchError, extract
from .paste import DEFAULT_MAX_CHARS, DEFAULT_MIN_LINES, read_prompt, route


def summary(ex) -> str:
    out = [f"source: {ex.source} ({ex.kind})  title: {ex.title!r}",
           f"tables: {len(ex.tables)}  ({sum(len(t.rows) for t in ex.tables)} rows)  "
           f"methods: {sorted({t.method for t in ex.tables})}",
           f"visible text: {len(ex.text)} chars   markdown: {len(ex.body_md)} chars",
           f"images: {len(ex.images)}  read by OCR: {sum(i.status == 'ocr' for i in ex.images)}",
           f"metadata items: {len(ex.metadata)}",
           f"removed: {ex.removed}",
           f"hidden findings: {len(ex.hidden_findings)}   "
           f"render check: {ex.visibility.get('status', 'not run')}"
           + (f", {ex.visibility.get('words_unseen')}/{ex.visibility.get('words_in_text')} words unseen, "
              f"signal={ex.visibility.get('signal')}" if ex.visibility.get('status') == 'ok' else ""),
           f"normalisation: {ex.normalization}"]
    for f in ex.hidden_findings:
        out.append(f"  [{f.action}] {f.kind} @ {f.location}: {f.reason}" + (f"  | {f.excerpt[:70]!r}" if f.excerpt else ""))
    for im in ex.images:
        out.append(f"  image {im.url[:70]!s:72} -> {im.status}")
    out += [f"note: {n}" for n in ex.notes]
    return "\n".join(out)


def prompt_main(argv) -> int:
    ap = argparse.ArgumentParser(prog="python -m ingest prompt")
    ap.add_argument("--paste-lines", type=int, default=DEFAULT_MIN_LINES,
                    help=f"pastes with at least this many lines go to a file (default {DEFAULT_MIN_LINES})")
    ap.add_argument("--paste-chars", type=int, default=DEFAULT_MAX_CHARS,
                    help=f"... or with more than this many characters (default {DEFAULT_MAX_CHARS})")
    ap.add_argument("--out-dir", default="pastes")
    ap.add_argument("--paste-format", choices=["md", "txt"], default="md")
    args = ap.parse_args(argv)
    try:
        segs = read_prompt("> ", stdout=sys.stderr)  # the prompt UI on stderr, the result on stdout
    except (KeyboardInterrupt, EOFError):
        return 130
    split = route(segs, min_lines=args.paste_lines, max_chars=args.paste_chars,
                  out_dir=args.out_dir, fmt=args.paste_format)
    json.dump(split.to_dict(), sys.stdout, indent=2, ensure_ascii=False)
    print()
    return 0


def main(argv=None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    if argv[:1] == ["prompt"]:
        return prompt_main(argv[1:])
    ap = argparse.ArgumentParser(prog="python -m ingest", description="extract to Markdown; "
                                 "use `python -m ingest prompt` to read a prompt with paste detection")
    ap.add_argument("target", help=".pdf / .csv / .html / image path, or https:// URL")
    ap.add_argument("--format", choices=["md", "report", "json", "summary"], default="md",
                    help="md: the Q-LLM input (content only); report: our findings, for you; json: everything")
    ap.add_argument("-o", "--output", help="write to this file (.md or .txt) instead of stdout")
    ap.add_argument("--no-ocr", action="store_true", help="do not read images or fall back to OCR")
    ap.add_argument("--force-ocr", action="store_true", help="OCR every PDF page, ignoring its text layer")
    ap.add_argument("--no-hidden-check", action="store_true",
                    help="skip hidden-content detection and the render-and-OCR diff (faster)")
    ap.add_argument("--no-normalize", action="store_true", help="skip Unicode normalisation (NFKC, emoji, ...)")
    ap.add_argument("--include-metadata", action="store_true",
                    help="also give the Q-LLM the page metadata (<meta>, JSON-LD, link targets, annotations)")
    ap.add_argument("--allow-offsite-images", action="store_true",
                    help="also fetch images hosted on other domains (SSRF checks still apply)")
    args = ap.parse_args(argv)

    try:
        ex = extract(args.target, ocr=not args.no_ocr, force_ocr=args.force_ocr,
                     allow_offsite_images=args.allow_offsite_images, check_hidden=not args.no_hidden_check,
                     normalize=not args.no_normalize)
    except (FetchError, ValueError, OSError) as exc:
        print(json.dumps({"ok": False, "error": type(exc).__name__, "reason": str(exc)}, indent=2))
        return 2

    if args.format == "md":
        result = ex.to_markdown(include_metadata=args.include_metadata)
    elif args.format == "report":
        result = ex.to_report()
    elif args.format == "summary":
        result = summary(ex) + "\n"
    else:
        result = json.dumps(ex.to_dict(), indent=2, ensure_ascii=False) + "\n"
    if args.output:
        Path(args.output).write_text(result, encoding="utf-8")
        print(f"wrote {args.output}", file=sys.stderr)
    else:
        sys.stdout.write(result)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
