"""Prepare an attached document: file -> lines -> injection check -> safety decision.

    extract (ocr/extract.py read_document) -> classify every line (injection/doc_model.py, D117)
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
from .decide import M_THRESHOLD, decide, report_text
from .sanitize import sanitize


def prepare(path: str | Path, level: str, scorer=None) -> dict:
    """The prepared document as a dict. Never raises for document problems."""
    from ...ocr.extract import OcrFailed, read_document

    p = Path(path)
    name = p.name
    try:
        msg = read_document(p)
    except OcrFailed as exc:
        return _blocked(name, str(exc))
    out = prepare_message(msg, level, name, scorer=scorer)
    if out.get("ok"):
        out.update(kind="document", path=str(p.resolve()), sha256=hashlib.sha256(p.read_bytes()).hexdigest())
    return out


def prepare_message(msg, level: str, name: str, *, scorer=None, classifier_input: list[str] | None = None,
                    label: str = "Document", verdict=None) -> dict:
    """Tagged lines -> injection check -> safety decision -> sanitised readable lines.

    Shared by documents, web pages (readers/web) and pastes (readers/paste): the same
    classifier, the same formula and levels (decide.py). `classifier_input` is the text the
    classifier scores, one entry per line (default: the lines themselves; web pages pass
    lines with look-alike letters folded). `label` names the source in the report. `verdict`:
    one already computed for these lines (the web model's worker, D104); then no model is loaded here.
    Otherwise the document model scores them (D117). `scorer`: a stand-in score function for offline
    tests, run through classifier.py's chunking instead of the model."""
    if not msg.lines:
        return _blocked(name, "no readable line was found")
    per_level = False   # documents scored here by the document model: its per-level W and line thresholds (D140)
    if verdict is None:
        from ...injection.classifier import ClassifierFailed, classify_lines

        texts = classifier_input if classifier_input is not None else [ln.content for ln in msg.lines]
        try:
            if scorer is not None:
                verdict = classify_lines(texts, scorer)
            else:
                from ...injection.doc_model import DocModel
                verdict = DocModel().verdict(texts, level)
                per_level = True
        except ClassifierFailed as exc:
            return _blocked(name, str(exc))
    d = decide(msg, verdict.flagged, verdict.max_score, verdict.whole_chunk, level,
               getattr(verdict, "m_cutoff", M_THRESHOLD), w_per_level=per_level,
               blamed=getattr(verdict, "blamed", None) if per_level else None)
    read = []
    for ln in d.read:
        text, _ = sanitize(ln["text"])
        if text.strip():
            read.append({**ln, "text": text})
    if secrets.scan("\n".join(ln["text"] for ln in read)) is not None:
        return _blocked(name, "it contains something that looks like a key or password")
    out = {
        "ok": True, "file": name, "path": "", "sha256": "",
        "delta": msg.delta, "delta_dash": verdict.delta_dash, "chunk_scores": [round(s, 4) for s in verdict.chunk_scores],
        **d.as_dict(), "read": read,
    }
    out["report_text"] = report_text(d, name, label)
    return out


JOB_KEYS = ("kind", "file", "path", "host", "sha256", "read", "suspects", "reasons", "level", "signals", "band",
            "remote_ok")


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
        kind=prepared.get("kind", "document"), host=prepared.get("host", ""),
        # A file goes to a remote reader only when the user said so for it (D132); web pages
        # and pastes are as before.
        local_only=prepared.get("kind", "document") == "document" and not prepared.get("remote_ok"),
    )


def _blocked(name: str, detail: str) -> dict:
    e = PipelineError("E_DOCUMENT_BLOCKED", name=name, detail=detail)
    return {"ok": False, "file": name, "code": e.code, "message": e.message, "memory": e.memory}


def prepare_subprocess(path: str | Path, level: str, timeout: float = 600.0) -> dict:
    """Run prepare() in `python -m pipeline.readers.document`; trust only its JSON line."""
    return run_reader("pipeline.readers.document", {"path": str(Path(path).resolve()), "level": level},
                      Path(path).name, timeout, "the document reader")


def run_reader(module: str, job: dict, name: str, timeout: float, what: str) -> dict:
    """Run a reader child process (`python -m <module>`, `job` as JSON on stdin) and trust only
    its last JSON line. Any failure becomes a blocked result for `name`."""
    try:
        proc = subprocess.run([sys.executable, "-I", "-m", module], input=json.dumps(job), text=True,
                              capture_output=True, timeout=timeout, cwd=str(REPO_ROOT))
    except subprocess.TimeoutExpired:
        return _blocked(name, f"reading it took longer than {int(timeout)} s")
    lines = proc.stdout.strip().splitlines()
    try:
        result = json.loads(lines[-1]) if proc.returncode == 0 and lines else None
    except json.JSONDecodeError:
        result = None
    if not isinstance(result, dict) or not isinstance(result.get("ok"), bool):
        return _blocked(name, f"{what} failed (exit code {proc.returncode})")
    return result


__all__ = ["docref", "for_job", "prepare", "prepare_message", "prepare_subprocess", "run_reader"]
