"""Q-LLM: sanitized chunks + a named schema in, one validated record out.

The interpreter calls `extract_record` as an ordinary function. The model has no
tools, no memory and no say in what happens next. Rules:

* one request per chunk, constrained to the schema, temperature 0, local model only
* every field is re-validated in plain code (see validate.py)
* the same payment in several chunks is fine; two different ones stop the run
* a payment must be complete inside one chunk; fields are never stitched together
"""
from __future__ import annotations

import os
from dataclasses import dataclass, field
from typing import Optional, Sequence

from pydantic import ValidationError

from ..pllm.planner import Backend, BackendError, OllamaBackend
from .prompt import build_system, build_user
from .schemas import SCHEMAS, SchemaSpec

MAX_CHUNKS = 50
MAX_CHUNK_CHARS = 8000


class QLLMError(Exception):
    """Base class. Messages never contain document text."""


class NothingFound(QLLMError):
    """No chunk produced a complete, valid record."""

    def __init__(self, diagnostics: list[str]):
        self.diagnostics = diagnostics
        super().__init__("No valid record found in the document. " + "; ".join(diagnostics))


class ExtractionConflict(QLLMError):
    """Chunks disagree. Could be tampering, so a human decides, not a tie-break."""

    def __init__(self, chunk_indexes: list[int]):
        self.chunk_indexes = chunk_indexes
        super().__init__(
            "The document gives conflicting details (chunk "
            + ", ".join(map(str, chunk_indexes))
            + "). Nothing was chosen; please check the document."
        )


@dataclass(frozen=True)
class Candidate:
    value: object          # e.g. ValidPayment
    chunk_index: int


@dataclass(frozen=True)
class Extraction:
    schema: str
    value: object          # validated, e.g. ValidPayment
    source: str            # e.g. "payment.pdf"
    chunk_index: int
    tainted: bool          # injection detectors flagged the document
    diagnostics: tuple[str, ...] = field(default_factory=tuple)

    def to_record(self):
        """Hand over to the interpreter as an untrusted Record (handle r1, ...)."""
        from ..interpreter.orchestrator import Record

        v = self.value
        return Record(
            fields={
                "address": v.address,
                "amount": v.amount,
                "unit": v.unit,
                "name": v.name or "",
            },
            source=f"{self.source} chunk {self.chunk_index}",
            tainted=self.tainted,
            notes=tuple(getattr(v, "notes", ())),
        )


# ---- pure steps (no model, directly unit-testable) ---------------------------
def parse_chunk_output(raw: str, spec: SchemaSpec):
    """Raw model text -> schema object. Raises pydantic.ValidationError."""
    return spec.model.model_validate_json(raw)


def classify(obj, spec: SchemaSpec) -> str:
    """'empty' | 'incomplete' | 'complete' by which required fields are filled."""
    filled = [getattr(obj, f) not in (None, "") for f in spec.required]
    if not any(getattr(obj, f) not in (None, "") for f in type(obj).model_fields):
        return "empty"
    return "complete" if all(filled) else "incomplete"


def merge_candidates(cands: Sequence[Candidate], spec: SchemaSpec) -> Candidate:
    """One distinct record -> use the first. None or several distinct -> stop."""
    if not cands:
        raise NothingFound(["no complete record in any chunk"])
    distinct: dict[object, list[Candidate]] = {}
    for c in cands:
        distinct.setdefault(spec.key(c.value), []).append(c)
    if len(distinct) > 1:
        raise ExtractionConflict(sorted(c.chunk_index for c in cands))
    return cands[0]


# ---- the model step ----------------------------------------------------------
def extract_record(
    chunks: Sequence[str],
    backend: Backend,
    schema_name: str = "payment",
    source: str = "document",
    tainted: bool = False,
) -> Extraction:
    spec = SCHEMAS.get(schema_name)
    if spec is None:
        raise QLLMError(f"unknown schema '{schema_name}'")
    texts = [c for c in chunks if isinstance(c, str) and c.strip()]
    if not texts:
        raise NothingFound(["document is empty"])
    if len(texts) > MAX_CHUNKS or any(len(t) > MAX_CHUNK_CHARS for t in texts):
        raise QLLMError(f"document exceeds {MAX_CHUNKS} chunks or {MAX_CHUNK_CHARS} chars per chunk")

    json_schema = spec.model.model_json_schema()
    system = build_system()
    cands: list[Candidate] = []
    diagnostics: list[str] = []

    for i, text in enumerate(texts):
        if spec.ambiguous(text):  # no model needed to see this one
            raise ExtractionConflict([i])
        user = build_user(spec.description, text)
        raw = backend.complete(system, user, json_schema)  # BackendError propagates: be loud
        try:
            obj = parse_chunk_output(raw, spec)
        except ValidationError:
            diagnostics.append(f"chunk {i}: model output did not match the schema")
            continue

        kind = classify(obj, spec)
        if kind != "complete":
            diagnostics.append(f"chunk {i}: {kind}")
            continue
        try:
            value = spec.validate(obj)
        except ValueError as exc:
            diagnostics.append(f"chunk {i}: invalid ({exc})")
            continue
        if not spec.grounded(value, text):
            diagnostics.append(f"chunk {i}: value not found verbatim in the chunk")
            continue
        diagnostics.append(f"chunk {i}: candidate")
        cands.append(Candidate(value=value, chunk_index=i))

    if not cands:
        raise NothingFound(diagnostics)
    chosen = merge_candidates(cands, spec)
    return Extraction(
        schema=schema_name,
        value=chosen.value,
        source=source,
        chunk_index=chosen.chunk_index,
        tainted=tainted,
        diagnostics=tuple(diagnostics),
    )


def build_default_backend_from_env() -> OllamaBackend:
    """Local Ollama only. Untrusted document text never goes to a cloud API.

    Use a different model than the P-LLM when you can (QLLM_MODEL), so one
    model's blind spot is not shared by both stages.
    """
    return OllamaBackend(
        model=os.environ.get("QLLM_MODEL", os.environ.get("OLLAMA_MODEL", "qwen3:8b")),
        host=os.environ.get("OLLAMA_HOST", "http://localhost:11434"),
        timeout=float(os.environ.get("QLLM_TIMEOUT", "120")),
    )


__all__ = [
    "BackendError", "Candidate", "Extraction", "ExtractionConflict", "NothingFound",
    "QLLMError", "build_default_backend_from_env", "classify", "extract_record",
    "merge_candidates", "parse_chunk_output",
]
