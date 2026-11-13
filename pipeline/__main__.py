"""CLI: chat with the wallet assistant.

    uv run python -m pipeline                       # interactive
    uv run python -m pipeline "pay 0.1 eth to alice"
    uv run python -m pipeline --doc invoice.txt --network anvil

Settings come from the environment and pipeline/.env (see docs/pipeline/ARCHITECTURE.md).
"""
from __future__ import annotations

import argparse
import sys
from pathlib import Path

from .core.config import NETWORKS, Settings
from .core.errors import PipelineError
from .cli_progress import CliProgress
from .core.models import ModelGateway
from .core.progress import Progress, null
from .core.registry import Registry
from .core.security import logging as safe_logging
from .graph.build import build, run_turn
from .graph.session import Session
from .sinks.policy_engine import PolicyEngineSink


def make_session(settings: Settings, progress: Progress = null) -> Session:
    gateway = ModelGateway(settings)
    gateway.progress = progress
    registry = Registry.load(settings.utilities, gateway=gateway, settings=settings)
    sink = PolicyEngineSink(settings)
    sink.progress = progress
    return Session(settings=settings, gateway=gateway, registry=registry,
                   sinks={"policy_engine": sink}, directory=sink.directory())


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog="python -m pipeline", description="AI-assisted wallet (test networks only)")
    ap.add_argument("message", nargs="*", help="first message (optional)")
    ap.add_argument("--doc", action="append", default=[], help="attach a document: pdf, docx, xlsx, png/jpg/tiff/webp, txt/md, csv/tsv (repeatable)")
    ap.add_argument("--network", choices=NETWORKS, help="override PIPELINE_NETWORK")
    ap.add_argument("--quiet", action="store_true", help="don't show progress lines and timings")
    args = ap.parse_args(argv)

    safe_logging.setup()
    progress = None if args.quiet else CliProgress()
    try:
        settings = Settings.from_env()
        if args.network:
            settings = Settings(**{**settings.__dict__, "network": args.network})
        session = make_session(settings, progress or null)
        for path in args.doc:
            p = Path(path)
            handle = session.add_document_file(p)
            doc = session.documents[handle]
            print(f"Attached {p.name} as {handle}.")
            for reason in doc.taint_reasons:
                print(f"  note: {reason}")
    except (PipelineError, OSError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    if not session.directory.available:
        print("warning: couldn't read wallets and payees from the policy engine; names can't be checked "
              "until it is reachable.", file=sys.stderr)
    print(f"Wallet assistant on {settings.network}. Type 'exit' to quit.")
    graph = build(session)
    pending = " ".join(args.message).strip() or None
    while True:
        if pending is None:
            try:
                pending = input("you> ")
            except (EOFError, KeyboardInterrupt):
                print()
                return 0
        if pending.strip().lower() in ("exit", "quit"):
            return 0
        if progress is not None:
            progress.start_turn()
        try:
            reply, _ = run_turn(graph, session, pending)
        finally:
            if progress is not None:
                progress.end_turn()   # stops the spinner even on Ctrl+C or a crash
        pending = None
        if reply:
            print(f"assistant> {reply}")


if __name__ == "__main__":
    raise SystemExit(main())
