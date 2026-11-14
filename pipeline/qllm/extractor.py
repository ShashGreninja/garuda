"""The Q-LLM: verified document lines + a schema in, checked records out.

The quarantined model sees one chunk of one document (inside a random tag) and
the JSON Schema built from the P-LLM's schema spec, plus the spec's short
descriptions. It never sees the user's request, names, memory or other chunks,
and it has no tools. Every value it returns is checked in plain code
(`schema_types.coerce`): addresses and amounts must appear verbatim in the chunk.

Chunking: LangChain's RecursiveCharacterTextSplitter. Records from all chunks are
merged (identical ones once); a record missing a required field is dropped.
"""
from __future__ import annotations

import json
import re
import secrets
from contextlib import nullcontext

from langchain_core.messages import HumanMessage
from langchain_text_splitters import RecursiveCharacterTextSplitter

from ..core.errors import PipelineError
from ..core.paths import PIPELINE_DIR
from ..core.progress import Phase
from ..core.security.vault import CloudMasker
from ..interpreter.schema_types import SchemaSpec, coerce, llm_schema

MAX_CHARS = 200_000
MAX_CHUNKS = 50
CHUNK_SIZE = 1500
CHUNK_OVERLAP = 200
SYSTEM = (PIPELINE_DIR / "qllm" / "prompts" / "system.txt").read_text(encoding="utf-8")


class Row(dict):
    """One checked record ({field: value}); `.sources` maps each field to the document line
    numbers its value was found on. Compares like a plain dict."""
    sources: dict[str, tuple[int, ...]]

    def __init__(self, values: dict, sources: dict[str, tuple[int, ...]] | None = None):
        super().__init__(values)
        self.sources = dict(sources or {})


_NUMBER = re.compile(r"(?:0|[1-9][0-9]*)(?:\.[0-9]+)?")


def _needle(ftype: str, raw) -> str | None:
    """The text to look for in the document lines, for one raw Q-LLM value."""
    if not isinstance(raw, str) or not raw.strip():
        return None
    s = raw.strip()
    if ftype in ("eth_amount", "decimal", "integer"):
        m = _NUMBER.search(s)
        return m.group(0) if m else None
    return s


def source_lines(ftype: str, raw, chunk: str, lines) -> tuple[int, ...]:
    """Line numbers (inside this chunk) on which the raw value appears."""
    needle = _needle(ftype, raw)
    if needle is None:
        return ()
    hits = []
    for ln in lines or ():
        text = ln["text"]
        if text not in chunk:
            continue
        if ftype in ("eth_amount", "decimal", "integer"):
            found = re.search(rf"(?<![0-9.]){re.escape(needle)}(?![0-9])", text) is not None
        else:
            found = needle.lower() in text.lower()
        if found:
            hits.append(int(ln["line"]))
    return tuple(hits)


class Extractor:
    def __init__(self, gateway):
        self.gateway = gateway
        self.splitter = RecursiveCharacterTextSplitter(chunk_size=CHUNK_SIZE, chunk_overlap=CHUNK_OVERLAP)

    def chunks(self, text: str, name: str) -> list[str]:
        if len(text) > MAX_CHARS:
            raise PipelineError("E_DOCUMENT", name=name, detail=f"longer than {MAX_CHARS} characters")
        parts = [c for c in self.splitter.split_text(text) if c.strip()]
        if not parts:
            raise PipelineError("E_DOCUMENT", name=name, detail="the document is empty")
        if len(parts) > MAX_CHUNKS:
            raise PipelineError("E_DOCUMENT", name=name, detail=f"more than {MAX_CHUNKS} chunks")
        return parts

    def extract(self, text: str, name: str, spec: SchemaSpec,
                suspect_addresses: frozenset[str] = frozenset(), lines=()) -> list[Row]:
        """Records as {field: value or None}, each with `.sources` (line numbers) when `lines`
        ([{line, tag, text}] of the readable lines) is given. Raises E_DOCUMENT when none is usable."""
        parts = self.chunks(text, name)
        open_phase = getattr(self.gateway, "phase", None)
        with open_phase(Phase.READING_DOCUMENT) if open_phase else nullcontext():
            return self._extract(parts, name, spec, suspect_addresses, lines)

    def _extract(self, parts: list[str], name: str, spec: SchemaSpec, suspects: frozenset[str],
                 lines=()) -> list[Row]:
        schema = llm_schema(spec)
        guide = {k: {"type": f.type, **({"values": f.values} if f.values else {}),
                     **({"description": f.description} if f.description else {})}
                 for k, f in spec.fields.items()}
        found: list[Row] = []
        problems: list[str] = []
        for i, chunk in enumerate(parts):
            tag = f"document-{secrets.token_hex(8)}"
            user = (f"Fill these fields for each record the chunk states"
                    f"{' (there may be several)' if spec.many else ''}.\n"
                    f"WHAT TO LOOK FOR: {spec.description or 'see the field list'}\n"
                    f"FIELDS: {json.dumps(guide)}\n\n<{tag}>\n{chunk}\n</{tag}>")
            result = self.gateway.invoke_json("qllm", SYSTEM, [HumanMessage(user)], schema,
                                              masker=CloudMasker(mask_addresses=True))
            for j, item in enumerate(result.data.get("records", [])):
                try:
                    rec = self._check(item, chunk, spec, suspects)
                except ValueError as exc:
                    problems.append(f"chunk {i} record {j}: {exc}")
                    continue
                src = {k: source_lines(f.type, item.get(k), chunk, lines) for k, f in spec.fields.items()}
                if rec in found:                     # same record seen in an overlapping chunk
                    old = found[found.index(rec)]
                    old.sources = {k: tuple(sorted(set(old.sources.get(k, ())) | set(v))) for k, v in src.items()}
                else:
                    found.append(Row(rec, src))
        if not found:
            raise PipelineError("E_DOCUMENT", name=name, detail="; ".join(problems[:4]) or "nothing matching was stated")
        return found

    @staticmethod
    def _check(item: dict, chunk: str, spec: SchemaSpec, suspects: frozenset[str]) -> dict:
        out = {}
        for fname, f in spec.fields.items():
            try:
                value = coerce(f, item.get(fname), chunk)
            except ValueError as exc:
                if f.required:
                    raise ValueError(f"{fname}: {exc}") from None
                value = None
            if value is None and f.required:
                raise ValueError(f"{fname}: not stated")
            if f.type == "address" and isinstance(value, str) and value.lower() in suspects:
                raise ValueError(f"{fname}: the address sits next to an injection attempt")
            out[fname] = value
        return out


__all__ = ["Extractor", "Row", "source_lines"]
