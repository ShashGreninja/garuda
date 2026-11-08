"""Command-line entry point: python -m pipeline "send 0.05 ETH to vinay" [--file invoice.pdf] ...

Exit codes: 0 written (or explained), 2 clarification needed, 3 review required but not given,
4 unsupported, 5 rejected/blocked, 6 model unavailable.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

from .config import Settings
from .core import output, present, review
from .core.audit import Audit, hash_id
from .core.directory import Directory
from .errors import PipelineStop
from .ingest import load_bytes, load_path, load_url
from .llm.backends import make_backend
from .orchestrator import Pipeline

EXIT = {"draft": 0, "explain": 0, "clarify": 2, "unsupported": 4, "rejected": 5}


def _args(argv):
    p = argparse.ArgumentParser(prog="python -m pipeline", description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("prompt", nargs="?", default="", help="what you want, e.g. \"send 0.05 ETH to vinay\"")
    p.add_argument("--file", action="append", default=[], help="attach a PDF/PNG/JPG/CSV/TXT/MD/HTML file (untrusted)")
    p.add_argument("--url", help="attach a web page you trust the address of (https only, untrusted content)")
    p.add_argument("--paste-file", help="text you would have pasted (treated as untrusted, like an attachment)")
    p.add_argument("--payer", help="wallet name from your saved wallets")
    p.add_argument("--directory", help="payers/payees JSON (default: the policy engine's store.json)")
    p.add_argument("--out", default="out/policy_input.json", help="output .json (single) or folder (batch)")
    p.add_argument("--format", choices=output.FORMATS, default="engine", help="output contract (default: engine)")
    p.add_argument("--backend", help="ollama | openai | mock (default: $LLM_BACKEND or ollama)")
    p.add_argument("--approve", help="non-interactive review: first 8 chars of the draft digest")
    p.add_argument("--suffix", action="append", default=[], help="non-interactive review: N=last6 (1-based)")
    p.add_argument("--total", default="", help="non-interactive review: total ETH, when amounts come from a document")
    p.add_argument("--dry-run", action="store_true", help="prepare and show the draft, write nothing")
    p.add_argument("--json", action="store_true", help="machine-readable result on stdout")
    p.add_argument("--no-audit", action="store_true", help="do not append to the audit log")
    return p.parse_args(argv)


def main(argv=None) -> int:
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(errors="backslashreplace")  # Windows consoles cannot print every character
        except (AttributeError, ValueError):
            pass
    a = _args(argv)
    cfg = Settings()
    backend_kind = a.backend or cfg.backend
    try:
        directory = Directory.load(a.directory)
        pl = make_backend(backend_kind, cfg.pllm_model, cfg)
        ql = make_backend(backend_kind, cfg.qllm_model, cfg)
    except (PipelineStop, ValueError, FileNotFoundError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 5
    audit = Audit(cfg.state_dir, enabled=not a.no_audit)
    pipe = Pipeline(cfg, directory, pl, ql, audit)

    docs = []
    try:
        for i, f in enumerate(a.file, 1):
            docs.append(load_path(f, cfg, handle=f"$doc{len(docs) + 1}"))
        if a.url:
            d, egress = load_url(a.url, cfg, handle=f"$doc{len(docs) + 1}")
            audit.log("egress", kind="web_fetch", **egress)
            docs.append(d)
        if a.paste_file:
            raw = Path(a.paste_file).read_bytes()
            docs.append(load_bytes(raw, "pasted-text", cfg, handle=f"$doc{len(docs) + 1}", kind_hint="paste"))
    except PipelineStop as exc:
        print(f"Could not read the attachment: {exc}", file=sys.stderr)
        return 5

    interactive = sys.stdin.isatty() and not a.json
    prompt = a.prompt
    if not prompt and interactive and not a.file and not a.url and not a.paste_file:
        try:
            prompt = _read_typed_prompt(cfg, docs)
        except (EOFError, KeyboardInterrupt, PipelineStop) as exc:
            print(f"\nNothing prepared. {exc if isinstance(exc, PipelineStop) else ''}".rstrip())
            return 5
    rounds = 0
    while True:
        res = pipe.prepare(prompt, docs, a.payer)
        if res.status == "clarify" and interactive and rounds < cfg.max_clarify_rounds:
            rounds += 1
            print(f"\n? {res.message}")
            try:
                extra = input("> ").strip()
            except EOFError:
                extra = ""
            if not extra:
                break
            prompt = f"{prompt}. {extra}" if prompt else extra
            continue
        break

    if res.status != "draft":
        if a.json:
            print(json.dumps({"status": res.status, "code": res.code, "message": res.message}))
        else:
            label = {"clarify": "Needs clarification", "explain": "", "unsupported": "Not supported",
                     "rejected": "Stopped"}[res.status]
            print(f"{label + ': ' if label else ''}{res.message}")
        return EXIT[res.status] if res.code != "model_unavailable" else 6

    draft = res.draft
    if not a.json:
        print("\n" + present.render(draft) + "\n")
    if draft.requires_review:
        problems = _review(draft, a, interactive)
        if problems:
            audit.log("review", approved=False, problems=problems)
            if a.json:
                print(json.dumps({"status": "review_required", "digest": draft.digest, "problems": problems}))
            else:
                print("Not approved: " + " ".join(problems))
            return 3
        draft.approved_digest = draft.digest  # what the user approved (binding changes trust labels -> digest)
        draft.bind_all()
        audit.log("review", approved=True, digest=hash_id(draft.approved_digest))
    if a.dry_run:
        print("Dry run: nothing written.")
        return 0
    try:
        paths = output.write(draft, Path(a.out), a.format)
    except FileExistsError as exc:
        print(f"error: {exc.filename} already exists; choose another --out (exports are never overwritten).",
              file=sys.stderr)
        return 5
    audit.log("output", files=[str(p) for p in paths], format=a.format, digest=hash_id(draft.approved_digest or draft.digest))
    if a.json:
        print(json.dumps({"status": "written", "files": [str(p) for p in paths], "digest": draft.digest,
                          "payloads": output.render(draft, a.format)}))
    else:
        print("Written: " + ", ".join(str(p) for p in paths))
        print("Next: policy-engine run <file>  (it resolves names, applies your caps, shows the exact transaction "
              "and asks you before signing).")
    return 0


def _read_typed_prompt(cfg, docs: list) -> str:
    """Ask for the request. On POSIX terminals, pasted blocks (multi-line or > 200 chars) are split off as an
    untrusted attachment (paste detection ported from branch f0101_web_extract_and_detect_cpy_paste)."""
    import os
    print("What do you want to do? (paste invoices or lists here too: they are treated as untrusted data)")
    if os.name != "posix":
        return input("> ")
    from .ingest.paste import read_prompt
    typed = []
    for seg in read_prompt("> "):
        if seg.kind == "paste" and ("\n" in seg.text.strip() or len(seg.text) > 200):
            docs.append(load_bytes(seg.text.encode(), "pasted-text", cfg, handle=f"$doc{len(docs) + 1}",
                                   kind_hint="paste"))
            typed.append(" (pasted content attached) ")
            print(f"[pasted block of {seg.text.count(chr(10)) + 1} line(s) attached as untrusted data]")
        else:
            typed.append(seg.text)
    return re.sub(r"\s{2,}", " ", "".join(typed)).strip()


def _review(draft, a, interactive: bool) -> list[str]:
    chal = review.challenges(draft)
    if a.approve:
        given = {}
        for s in a.suffix:
            n, _, v = s.partition("=")
            given[int(n) - 1] = v
        return review.verify(draft, given, a.approve, a.total)
    if not interactive:
        return [f"Review required (document values or findings). Re-run interactively, or pass --approve "
                f"{review.digest_prefix(draft)} with --suffix N=<last 6 chars> for each untrusted address"
                + (" and --total <ETH>." if review.needs_total(draft) else ".")]
    print("This draft contains values from untrusted content or findings, so it needs your confirmation.")
    given = {}
    try:
        for c in chal:
            given[c.index] = input(f"{c.prompt}: ")
        total = input("Amounts were read from a document. Type the TOTAL in ETH shown above: ") \
            if review.needs_total(draft) else ""
        code = input(f"To approve exactly this draft, type its approval code {review.digest_prefix(draft)}: ")
    except EOFError:
        return ["Review cancelled (no input)."]
    return review.verify(draft, given, code, total)


if __name__ == "__main__":
    sys.exit(main())
