"""CLI: chat with the wallet assistant (test networks only).

    uv run python -m pipeline                          # interactive
    uv run python -m pipeline "pay 0.01 eth to alice"
    uv run python -m pipeline --doc invoice.pdf        # attach a document as $doc1
    uv run python -m pipeline --socket /tmp/pe.sock    # another engine socket

Inside the chat, `attach <path>` adds a document and `exit` quits. A web address in a
message (acme.org/payouts, https://…) is read as $webN; text pasted into the prompt that is
longer than 160 characters is kept apart as $pasteN (the terminal's bracketed paste, or
burst timing, tells pasted from typed text). Both are checked for prompt injection and
hidden text when the message is sent, like an attached document.
Settings come from the environment and pipeline/.env (docs/pipeline/new/ARCHITECTURE.md).
"""
from __future__ import annotations

import argparse
import sys
from dataclasses import replace

from .cli_progress import CliProgress
from .core.config import Settings
from .core.errors import PipelineError
from .core.progress import null
from .core.security import logging as safe_logging
from .orchestrator.commands import handle as handle_command
from .orchestrator.graph import build, run_turn
from .orchestrator.session import make_session
from .readers.paste.terminal import read_prompt
from .ui import TerminalUI


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog="python -m pipeline", description="AI-assisted wallet (test networks only)")
    ap.add_argument("message", nargs="*", help="first message (optional)")
    ap.add_argument("--doc", action="append", default=[], help="attach a document: pdf, docx, xlsx, image, txt, md, csv (repeatable)")
    ap.add_argument("--socket", help="policy engine socket (default POLICY_ENGINE_SOCKET or /run/policy-engine/engine.sock)")
    ap.add_argument("--quiet", action="store_true", help="don't show progress lines and timings")
    ap.add_argument("--safety", choices=("easy", "medium", "hard"),
                    help="injection safety level for documents, web pages and pastes (default PIPELINE_INJECTION_LEVEL or medium)")
    args = ap.parse_args(argv)

    safe_logging.setup()
    progress = None if args.quiet else CliProgress()
    ui = TerminalUI()
    try:
        settings = Settings.from_env()
        if args.socket:
            settings = replace(settings, engine_socket=args.socket)
        if args.safety:
            settings = replace(settings, injection_level=args.safety)
        session = make_session(settings, ui, progress or null)
        for path in args.doc:
            print(f"Attached {path} as {session.attach(path)}.")
    except (PipelineError, OSError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    backend = "local Ollama" if settings.local_enabled() else (
        "OpenRouter" if settings.cloud_enabled("pllm") else "no model")
    print(f"Wallet assistant (models: {backend}). Type 'attach <file>' to add a document, name a web page, "
          "or paste text; 'safety' for the injection level, 'exit' to quit.")
    graph = build(session)
    pending = " ".join(args.message).strip() or None
    while True:
        segments = None
        if pending is None:
            try:
                if sys.stdin.isatty():
                    segments = read_prompt("you> ")            # tells pasted text from typed text
                    pending = "".join(s.text for s in segments)
                else:
                    pending = input("you> ")
            except (EOFError, KeyboardInterrupt):
                print()
                return 0
        text, pending = pending.strip(), None
        pasted = segments is not None and any(s.kind == "paste" for s in segments)
        if text.lower() in ("exit", "quit"):
            return 0
        reply = None if pasted else handle_command(session, text)
        if reply is not None:
            print(reply)
            continue
        if progress is not None:
            progress.start_turn()
        try:
            run_turn(graph, session, segments if pasted else text)
        finally:
            if progress is not None:
                progress.end_turn()


if __name__ == "__main__":
    raise SystemExit(main())
