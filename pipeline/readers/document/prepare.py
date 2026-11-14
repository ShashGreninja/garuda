"""Prepare an attached document: file -> lines -> injection check -> safety decision.

    extract (ocr/extract.py read_document) -> classify every line (injection/classifier.py)
      -> decide (decide.py, the safety level's table) -> secret scan + sanitise the lines that
      may be read -> a plain JSON "prepared document"

Runs when a file is attached, in its own short process (`python -m pipeline.readers.document`)
so the session never loads the OCR stack or the classifier model. The result is plain JSON:
the parent shows the report, asks the user when the decision says so, and keeps it. The
interpreter later builds its DocRef from it and never opens the file again.

Fail closed: an unreadable file, a classifier that can't run, a secret in a readable line or
no readable line at all -> {"ok": false, "code": "E_DOCUMENT_BLOCKED", ...}. Messages never
contain document text.
"""
from __future__ import annotations

import hashlib
import json
import subprocess
import sys
from pathlib import Path

from ...core.errors import PipelineError
from ...core.paths import REPO_ROOT
from ...core.security import secrets
from .decide import decide, report_text
from .sanitize import sanitize


def prepare(path: str | Path, level: str, scorer=None) -> dict:
    """The prepared document as a dict. Never raises for document problems."""
    from ...injection.classifier import ClassifierFailed, classify_lines
    from ...ocr.extract import OcrFailed, read_document

    p = Path(path)
    name = p.name
    try:
        msg = read_document(p)
    except OcrFailed as exc:
        return _blocked(name, str(exc))
    if not msg.lines:
        return _blocked(name, "no readable line was found")
    try:
        verdict = classify_lines([ln.content for ln in msg.lines], scorer)
    except ClassifierFailed as exc:
        return _blocked(name, str(exc))
    d = decide(msg, verdict.flagged, verdict.max_score, verdict.whole_chunk, level)
    read = []
    for ln in d.read:
        text, _ = sanitize(ln["text"])
        if text.strip():
            read.append({**ln, "text": text})
    if secrets.scan("\n".join(ln["text"] for ln in read)) is not None:
        return _blocked(name, "it contains something that looks like a key or password")
    out = {
        "ok": True, "file": name, "path": str(p.resolve()),
        "sha256": hashlib.sha256(p.read_bytes()).hexdigest(),
        "delta": msg.delta, "delta_dash": verdict.delta_dash, "chunk_scores": [round(s, 4) for s in verdict.chunk_scores],
        **d.as_dict(), "read": read,
    }
    out["report_text"] = report_text(d, name)
    return out


JOB_KEYS = ("file", "path", "sha256", "read", "suspects", "reasons", "level", "signals", "band")


def for_job(prepared: dict) -> dict:
    """What the interpreter process needs of a prepared document (no report, no withheld text)."""
    return {k: prepared[k] for k in JOB_KEYS if k in prepared}


def docref(handle: str, prepared: dict):
    """The interpreter's DocRef for a prepared document: only the lines that may be read."""
    from ...interpreter.values import DocRef

    read = tuple(prepared.get("read") or ())
    sig = prepared.get("signals") or {}
    return DocRef(
        handle=handle, name=prepared.get("file", "document"), text="\n".join(ln["text"] for ln in read),
        tainted=bool(prepared.get("reasons")), taint_reasons=tuple(prepared.get("reasons") or ()),
        suspect_addresses=frozenset(prepared.get("suspects") or ()), injection_score=sig.get("R"),
        sha256=prepared.get("sha256", ""), path=prepared.get("path", ""), lines=read,
        level=prepared.get("level", ""), risk=float(sig.get("S", 0.0)),
    )


def _blocked(name: str, detail: str) -> dict:
    e = PipelineError("E_DOCUMENT_BLOCKED", name=name, detail=detail)
    return {"ok": False, "file": name, "code": e.code, "message": e.message, "memory": e.memory}


def prepare_subprocess(path: str | Path, level: str, timeout: float = 600.0) -> dict:
    """Run prepare() in `python -m pipeline.readers.document`; trust only its JSON line."""
    job = json.dumps({"path": str(Path(path).resolve()), "level": level})
    try:
        proc = subprocess.run([sys.executable, "-m", "pipeline.readers.document"], input=job, text=True,
                              capture_output=True, timeout=timeout, cwd=str(REPO_ROOT))
    except subprocess.TimeoutExpired:
        return _blocked(Path(path).name, f"reading it took longer than {int(timeout)} s")
    lines = proc.stdout.strip().splitlines()
    try:
        result = json.loads(lines[-1]) if proc.returncode == 0 and lines else None
    except json.JSONDecodeError:
        result = None
    if not isinstance(result, dict) or not isinstance(result.get("ok"), bool):
        return _blocked(Path(path).name, f"the document reader failed (exit code {proc.returncode})")
    return result


__all__ = ["docref", "for_job", "prepare", "prepare_subprocess"]
