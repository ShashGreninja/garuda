"""The Q-LLM: verified document lines + a schema in, checked records out.

The quarantined model sees one chunk of one document (inside a random tag) and
the JSON Schema built from the P-LLM's schema spec, plus the spec's short
descriptions. It never sees the user's request, names, memory or other chunks,
and it has no tools. Every value it returns is checked in plain code
(`schema_types.coerce`): addresses and amounts must appear verbatim in the chunk.

Chunking (`chunk_lines`): whole lines only, about CHUNK_SIZE characters a chunk,
neighbours sharing about CHUNK_OVERLAP characters. A cut prefers a heading or the
end of a table, and a chunk that starts inside a Markdown table gets the table's
header row (and separator) repeated at its top, so the model knows the columns.

Merging (`merge_records`), in code, after every chunk is read: the Q-LLM fills the
same schema for each chunk; a record a chunk only partly states is kept, and records
that agree on every field they both have are merged (gaps filled, line numbers
joined) when they share an address or name, or when one adds nothing to the other.
For a single-record schema with no complete record, the partial records are combined
when no field has two different values. A record still missing a required field is
dropped. Each value is still checked against the chunk it was read from.
"""
from __future__ import annotations

import json
import re
import secrets
from contextlib import nullcontext

from langchain_core.messages import HumanMessage

from ..core.errors import PipelineError
from ..core.paths import PIPELINE_DIR
from ..core.progress import Phase
from ..core.security.vault import CloudMasker
from ..interpreter.schema_types import SchemaSpec, coerce, llm_schema

MAX_CHARS = 200_000
CHUNK_SIZE = 6000
CHUNK_OVERLAP = 400
MAX_CHUNKS = -(-MAX_CHARS // (CHUNK_SIZE - CHUNK_OVERLAP)) + 1   # enough for MAX_CHARS of text
MAX_RECORDS_PER_CHUNK = 60
IDENTITY_TYPES = ("address", "name")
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


# ---- chunking ---------------------------------------------------------------------------------

_TABLE_SEP = re.compile(r"^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)*\|?\s*$")


def _is_row(text: str) -> bool:
    return text.lstrip().startswith("|")


def _table_headers(texts: list[str]) -> dict[int, tuple[int, int]]:
    """For each table body row: the indexes of its table's header row and separator."""
    out: dict[int, tuple[int, int]] = {}
    i = 0
    while i < len(texts):
        if _is_row(texts[i]) and i + 1 < len(texts) and _TABLE_SEP.match(texts[i + 1]):
            j = i + 2
            while j < len(texts) and _is_row(texts[j]):
                out[j] = (i, i + 1)
                j += 1
            i = j
        else:
            i += 1
    return out


def _good_cut(texts: list[str], start: int, end: int) -> int:
    """A cut index in (start, end] that falls before a heading or after a table, else `end`."""
    floor = start + max(1, int((end - start) * 0.6))
    for b in range(end, floor - 1, -1):
        if b >= len(texts) or b <= start:
            continue
        if texts[b].lstrip().startswith("#") or (_is_row(texts[b - 1]) and not _is_row(texts[b])):
            return b
    return end


def chunk_lines(texts: list[str], size: int = CHUNK_SIZE, overlap: int = CHUNK_OVERLAP) -> list[str]:
    """Whole lines -> chunks of about `size` characters (see the module docstring)."""
    texts = [t for t in texts if t.strip()]
    headers = _table_headers(texts)
    chunks: list[str] = []
    start, n = 0, len(texts)
    while start < n:
        prefix: list[str] = []
        if start in headers:                  # starts inside a table: repeat its header
            h, s = headers[start]
            prefix = [texts[h], texts[s]]
        length = sum(len(p) + 1 for p in prefix)
        end = start
        while end < n and (end == start or length + len(texts[end]) + 1 <= size):
            length += len(texts[end]) + 1
            end += 1
        if end < n:
            end = _good_cut(texts, start, end)
        chunks.append("\n".join(prefix + texts[start:end]))
        if end >= n:
            break
        nxt, shared = end, 0
        while nxt - 1 > start and shared + len(texts[nxt - 1]) + 1 <= overlap:
            nxt -= 1
            shared += len(texts[nxt]) + 1
        start = nxt
    return chunks


# ---- merging ----------------------------------------------------------------------------------

def _compatible(a: dict, b: dict) -> bool:
    return all(a[k] is None or b[k] is None or a[k] == b[k] for k in a)


def _adds_nothing(a: dict, b: dict) -> bool:
    """Every value `a` has, `b` has too."""
    return all(a[k] is None or a[k] == b[k] for k in a)


def _shares_identity(a: dict, b: dict, spec: SchemaSpec) -> bool:
    return any(a[k] is not None and a[k] == b[k] for k, f in spec.fields.items() if f.type in IDENTITY_TYPES)


def _join(a: Row, b: Row) -> Row:
    values = {k: a[k] if a[k] is not None else b[k] for k in a}
    keys = set(a.sources) | set(b.sources)
    src = {k: tuple(sorted(set(a.sources.get(k, ())) | set(b.sources.get(k, ())))) for k in keys}
    return Row(values, src)


def _complete(r: dict, spec: SchemaSpec) -> bool:
    return all(r[k] is not None for k, f in spec.fields.items() if f.required)


def merge_records(found: list[Row], spec: SchemaSpec) -> tuple[list[Row], list[str]]:
    """Partial and repeated records from all chunks -> complete records (and problems)."""
    merged: list[Row] = []
    for r in found:
        for i, m in enumerate(merged):
            if _compatible(m, r) and (_adds_nothing(r, m) or _adds_nothing(m, r) or _shares_identity(m, r, spec)):
                merged[i] = _join(m, r)
                break
        else:
            merged.append(r)
    complete = [r for r in merged if _complete(r, spec)]
    problems: list[str] = []
    if not spec.many and not complete and merged:
        combined, conflict = merged[0], False
        for r in merged[1:]:
            if not _compatible(combined, r):
                conflict = True
                break
            combined = _join(combined, r)
        if conflict:
            problems.append("parts of the record disagree with each other")
        elif _complete(combined, spec):
            return [combined], problems
    for r in merged:
        if r not in complete and not _complete(r, spec):
            missing = sorted(k for k, f in spec.fields.items() if f.required and r[k] is None)
            problems.append(f"a record was dropped: {', '.join(missing)} not stated")
    return complete, problems


class Extractor:
    def __init__(self, gateway):
        self.gateway = gateway

    def chunks(self, text: str, name: str, lines=()) -> list[str]:
        if len(text) > MAX_CHARS:
            raise PipelineError("E_DOCUMENT", name=name, detail=f"longer than {MAX_CHARS} characters")
        texts = [ln["text"] for ln in lines] if lines else text.split("\n")
        parts = [c for c in chunk_lines(texts) if c.strip()]
        if not parts:
            raise PipelineError("E_DOCUMENT", name=name, detail="the document is empty")
        if len(parts) > MAX_CHUNKS:
            raise PipelineError("E_DOCUMENT", name=name, detail=f"more than {MAX_CHUNKS} chunks")
        return parts

    def extract(self, text: str, name: str, spec: SchemaSpec,
                suspect_addresses: frozenset[str] = frozenset(), lines=()) -> list[Row]:
        """Records as {field: value or None}, each with `.sources` (line numbers) when `lines`
        ([{line, tag, text}] of the readable lines) is given. Raises E_DOCUMENT when none is usable."""
        parts = self.chunks(text, name, lines)
        open_phase = getattr(self.gateway, "phase", None)
        with open_phase(Phase.READING_DOCUMENT) if open_phase else nullcontext():
            return self._extract(parts, name, spec, suspect_addresses, lines)

    def _extract(self, parts: list[str], name: str, spec: SchemaSpec, suspects: frozenset[str],
                 lines=()) -> list[Row]:
        schema = llm_schema(spec, max_records=MAX_RECORDS_PER_CHUNK)
        guide = {k: {"type": f.type, **({"values": f.values} if f.values else {}),
                     **({"description": f.description} if f.description else {})}
                 for k, f in spec.fields.items()}
        found: list[Row] = []
        problems: list[str] = []
        for i, chunk in enumerate(parts):
            tag = f"document-{secrets.token_hex(8)}"
            user = (f"Fill these fields for each record the chunk states"
                    f"{' (there may be several)' if spec.many else ''}. "
                    f"A record may be only partly in this chunk: fill what it states and leave the rest null.\n"
                    f"WHAT TO LOOK FOR: {spec.description or 'see the field list'}\n"
                    f"FIELDS: {json.dumps(guide)}\n\n<{tag}>\n{chunk}\n</{tag}>")
            result = self.gateway.invoke_json("qllm", SYSTEM, [HumanMessage(user)], schema,
                                              masker=CloudMasker(mask_addresses=True))
            for j, item in enumerate(result.data.get("records", [])):
                try:
                    rec = self._check(item, chunk, spec, suspects, problems, f"chunk {i} record {j}")
                except ValueError as exc:
                    problems.append(f"chunk {i} record {j}: {exc}")
                    continue
                if rec is None:
                    continue
                src = {k: source_lines(f.type, item.get(k), chunk, lines) if rec[k] is not None else ()
                       for k, f in spec.fields.items()}
                found.append(Row(rec, src))
        rows, merge_problems = merge_records(found, spec)
        if not rows:
            detail = "; ".join((problems + merge_problems)[:4]) or "nothing matching was stated"
            raise PipelineError("E_DOCUMENT", name=name, detail=detail)
        return rows

    @staticmethod
    def _check(item: dict, chunk: str, spec: SchemaSpec, suspects: frozenset[str],
               problems: list[str], where: str) -> dict | None:
        """One Q-LLM record -> checked values (None where a value is missing or fails its check),
        or None when nothing in it is usable. Raises ValueError to drop the whole record."""
        out = {}
        for fname, f in spec.fields.items():
            try:
                value = coerce(f, item.get(fname), chunk)
            except ValueError as exc:
                if f.required:
                    problems.append(f"{where}: {fname}: {exc}")
                value = None
            if f.type == "address" and isinstance(value, str) and value.lower() in suspects:
                raise ValueError(f"{fname}: the address sits next to an injection attempt")
            out[fname] = value
        if all(v is None for v in out.values()):
            return None
        return out


__all__ = ["Extractor", "Row", "chunk_lines", "merge_records", "source_lines"]
