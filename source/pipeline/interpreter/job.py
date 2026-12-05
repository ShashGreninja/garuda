"""The interpreter's input (a job) and output (a result), as JSON, and both ways to run one.

    parent ──job JSON on stdin──► python -m pipeline.interpreter ──result JSON on stdout──► parent

The child is a separate process: it gets the program, the schemas, the attached
documents, web pages and pastes as prepared when they came in (readable lines only,
already checked; `unusable` names the web pages that couldn't be used, and why) and the
wallet names. It never gets the conversation, the address
vault (user-typed addresses stay <ADDR_n> tokens) or the engine socket path. It
parses documents (OCR + injection scan) and calls the Q-LLM; nothing else.

`run_job()` is the same logic in-process, used by the child and by tests with fake deps.
"""
from __future__ import annotations

import json
import logging
import os
import subprocess
import sys
from dataclasses import asdict
from pathlib import Path
from typing import Callable

from pydantic import ValidationError

from ..core import telemetry
from ..core.errors import PipelineError
from ..core.paths import REPO_ROOT
from .runtime import Deps, Interpreter, Program
from .schema_types import SchemaSpec
from .values import ScriptError

log = logging.getLogger("pipeline.interpreter")
MAX_RESULT_BYTES = 4_000_000


def parse_schemas(raw: object) -> dict[str, SchemaSpec]:
    if raw is None:
        return {}
    if not isinstance(raw, dict) or len(raw) > 8:
        raise ScriptError("schemas must be an object of at most 8 named schemas", code="E_SCRIPT_REJECTED")
    out = {}
    for name, spec in raw.items():
        if not isinstance(name, str) or not name.isidentifier() or len(name) > 32:
            raise ScriptError("a schema name is a short identifier", code="E_SCRIPT_REJECTED")
        try:
            out[name] = SchemaSpec.model_validate(spec)
        except ValidationError as exc:
            first = exc.errors(include_input=False, include_url=False)[0]
            where = ".".join(str(p) for p in first.get("loc", ()))
            raise ScriptError(f"schema '{name}' {where}: {first.get('msg', 'invalid')}", code="E_SCRIPT_REJECTED") from None
    return out


def run_job(job: dict, deps_factory: Callable[[dict], Deps]) -> dict:
    """Job dict -> result dict. Never raises: every failure becomes {"ok": false, "error": ...}."""
    interp = None
    try:
        program = Program(script=job.get("script", ""), schemas=parse_schemas(job.get("schemas")))
        interp = Interpreter(program, deps_factory(job))
        emitted = interp.run()
        return {
            "ok": True,
            "requests": [asdict(e) for e in emitted],
            "groups": interp.groups,
            "conds": interp.conds,
            "docs": {h: {"name": d.name, "tainted": d.tainted, "taint_reasons": list(d.taint_reasons),
                         "injection_score": d.injection_score, "sha256": d.sha256, "path": d.path,
                         "level": d.level, "risk": d.risk, "kind": d.kind, "host": d.host}
                     for h, d in interp.docs.items()},
        }
    except ScriptError as exc:
        pe = getattr(exc, "pipeline_error", None)
        if pe is not None:
            err = {"code": pe.code, "message": pe.message, "memory": pe.memory, "line": exc.line}
            if pe.code == "E_MODEL_ASK":
                err["detail"] = str(pe.params.get("detail", ""))
        elif exc.code in ("E_SCRIPT_REJECTED", "E_PLAN_REJECTED"):
            e = PipelineError(exc.code, detail=exc.detail)
            err = {"code": exc.code, "message": e.message, "memory": e.memory, "line": exc.line}
        else:
            e = PipelineError("E_SCRIPT_FAILED", line=exc.line, detail=exc.detail)
            err = {"code": "E_SCRIPT_FAILED", "message": e.message, "memory": e.memory, "line": exc.line}
        return {"ok": False, "error": err}
    except PipelineError as exc:
        err = {"code": exc.code, "message": exc.message, "memory": exc.memory, "line": 0}
        if exc.code == "E_MODEL_ASK":
            err["detail"] = str(exc.params.get("detail", ""))
        return {"ok": False, "error": err}
    except Exception as exc:  # noqa: BLE001 - a bug must not leak data or crash the parent
        log.exception("interpreter crashed")
        e = PipelineError("E_INTERPRETER", detail=type(exc).__name__)
        return {"ok": False, "error": {"code": e.code, "message": e.message, "memory": e.memory, "line": 0}}


def real_deps(job: dict) -> Deps:
    """The child's deps: documents come prepared (already extracted, checked and decided at
    attach time, readers/document/prepare.py); the Q-LLM runs through the model gateway."""
    from ..core.config import Settings
    from ..core.models import ModelGateway
    from ..qllm.extractor import Extractor

    settings = Settings.from_config(job["config"]) if job.get("config") else Settings.from_env()

    def ask(role, failed, error, fallback):
        # The child can't reach the wallet: the parent asks the user and reruns the job (graph.interpret).
        raise PipelineError("E_MODEL_ASK", role=role, detail=error)

    extractor = Extractor(ModelGateway(settings, ask_fallback=ask))
    local = settings.local_reader()
    local_extractor = Extractor(ModelGateway(local)) if local is not None else None

    def extract(doc, spec):
        # A file the user keeps on this machine is read by a local model or not at all (D132).
        reader = extractor
        if doc.local_only and settings.reader_may_go_remote():
            if local_extractor is None:
                raise PipelineError("E_DOCUMENT_LOCAL", name=doc.name)
            reader = local_extractor
        return reader.extract(doc.text, doc.name, spec, doc.suspect_addresses, doc.lines)

    return deps_for(job, extract)


def deps_for(job: dict, extract) -> Deps:
    """Deps whose parse_document builds a DocRef from the job's prepared documents."""
    from ..readers.document.prepare import docref

    documents: dict[str, dict] = job.get("documents") or {}
    unusable: dict[str, dict] = job.get("unusable") or {}

    def parse(handle: str):
        if handle in unusable:       # a web page that couldn't be read, was blocked or declined
            u = unusable[handle]
            raise PipelineError(u.get("code", "E_WEB_UNAVAILABLE"), name=u.get("name", handle),
                                detail=u.get("detail", "it could not be read"))
        if handle not in documents:
            raise PipelineError("E_DOCUMENT_UNKNOWN", handle=handle)
        return docref(handle, documents[handle])

    return Deps(parse_document=parse, extract=extract, default_payer=job.get("default_payer"),
                wallets=tuple(job.get("wallets") or ()))


def run_subprocess(job: dict, timeout: float) -> dict:
    """Run the job in `python -m pipeline.interpreter`. The parent trusts only the JSON it gets back."""
    env = {k: v for k, v in os.environ.items() if k not in ("POLICY_ENGINE_SOCKET", "PYTHONSTARTUP", "PYTHONPATH")}
    try:
        with telemetry.span("interpreter.run"):
            # The child's spans are children of this one; its `OT` lines come back on its stderr.
            proc = subprocess.run(
                [sys.executable, "-I", "-m", "pipeline.interpreter"], input=json.dumps(job), capture_output=True,
                text=True, timeout=timeout, cwd=str(REPO_ROOT), env=telemetry.child_env(env),
            )
            telemetry.forward(proc.stderr)
    except subprocess.TimeoutExpired:
        raise PipelineError("E_INTERPRETER", detail=f"it ran longer than {int(timeout)} s") from None
    except OSError as exc:
        raise PipelineError("E_INTERPRETER", detail=type(exc).__name__) from None
    out = proc.stdout.strip().splitlines()
    if proc.returncode != 0 or not out or len(proc.stdout) > MAX_RESULT_BYTES:
        log.warning("interpreter exited code=%s", proc.returncode)
        raise PipelineError("E_INTERPRETER", detail=f"exit code {proc.returncode}")
    try:
        result = json.loads(out[-1])
    except json.JSONDecodeError:
        raise PipelineError("E_INTERPRETER", detail="its result wasn't JSON") from None
    if not isinstance(result, dict) or not isinstance(result.get("ok"), bool):
        raise PipelineError("E_INTERPRETER", detail="its result had the wrong shape")
    return result


def document_paths(paths: dict[str, Path]) -> dict[str, str]:
    return {h: str(Path(p).resolve()) for h, p in paths.items()}


__all__ = ["deps_for", "document_paths", "parse_schemas", "real_deps", "run_job", "run_subprocess"]
