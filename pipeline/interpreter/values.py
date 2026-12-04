"""Values inside the interpreter, each carrying where it came from (CaMeL capabilities).

- `Tracked`: one scalar plus its provenance:
    literal    written by the P-LLM in the script (checked by the gate against what the user typed)
    config     local configuration (the default wallet)
    tool       a trusted tool result (today())
    untrusted  read from a document by the Q-LLM
- `Record`: what qllm_extract returns: named Tracked fields from one document.
- `RecordChoice`: the document stated several different records where the schema wanted
  one. Reading a field gives a `Pick`; the gate asks the user to choose one record, and
  every Pick of that group takes the same index, so fields never mix across records.
- `DocRef`: a parsed document. Its text never leaves the interpreter except to the Q-LLM.
- `DocList`: a list whose length the document decided (qllm_extract's records with `many`, and
  comprehensions over them). Its length, its truth and whatever a loop over it writes count as
  read from the document (D118), so a document can't choose which requests are made.

`to_wire()` turns intent arguments into JSON for the gate: a leaf is
{"v", "p", "s", "t"} (value, provenance, source, tainted) and a pick is
{"pick": group, "options": [leaf, ...]}.
"""
from __future__ import annotations

from dataclasses import dataclass, field

LITERAL, CONFIG, TOOL, UNTRUSTED = "literal", "config", "tool", "untrusted"


@dataclass(frozen=True)
class Tracked:
    value: object
    prov: str = LITERAL
    source: str = "the plan"
    tainted: bool = False
    doc: str = ""          # handle of the document an untrusted value came from
    lines: tuple[int, ...] = ()   # document line numbers the value was found on
    rel: str = ""                 # worst reliability of those lines (core/doc_contract.Reliability)

    @property
    def untrusted(self) -> bool:
        return self.prov == UNTRUSTED


@dataclass(frozen=True)
class Record:
    fields: dict[str, Tracked]
    source: str
    doc: str              # handle of the document it came from
    tainted: bool = False


@dataclass(frozen=True)
class RecordChoice:
    group: str
    candidates: tuple[Record, ...]
    doc: str


@dataclass(frozen=True)
class Pick:
    group: str
    options: tuple[Tracked | None, ...]


class DocList(list):
    """A list a document decided the length of (D118). `source`, `doc` and `tainted` are those of
    the document, for the values its length and its loops make."""

    def __init__(self, items=(), source: str = "", doc: str = "", tainted: bool = False):
        super().__init__(items)
        self.source, self.doc, self.tainted = source, doc, tainted

    def like(self, items) -> "DocList":
        return DocList(items, self.source, self.doc, self.tainted)

    def tracked(self, value) -> Tracked:
        """`value` as a value read from this list's document."""
        return Tracked(value, UNTRUSTED, self.source, self.tainted, self.doc)


@dataclass
class DocRef:
    handle: str
    name: str                         # file name: shown to the user only, never to a model
    text: str = field(repr=False)     # the lines the safety decision allows the Q-LLM to read
    tainted: bool = False
    taint_reasons: tuple[str, ...] = ()
    suspect_addresses: frozenset[str] = frozenset()
    injection_score: float | None = None   # R (meta 600)
    sha256: str = ""
    path: str = ""
    lines: tuple[dict, ...] = field(default=(), repr=False)   # [{line, page, tag, text}] that may be read
    level: str = ""                   # safety level the document was prepared under (meta 604)
    risk: float = 0.0                 # risk score S (meta 605)
    kind: str = "document"            # "document" | "web" | "paste"
    host: str = ""                    # web pages: the site (meta 603)
    local_only: bool = False          # read only by a local Q-LLM, never sent off this machine (D131)


class ScriptError(Exception):
    """A failure while checking or running the script. The message is code-written, never data."""

    def __init__(self, detail: str, line: int = 0, code: str = "E_SCRIPT_FAILED"):
        super().__init__(detail)
        self.detail = detail
        self.line = line
        self.code = code


LEAF_KEYS = {"v", "p", "s", "t"}


def is_leaf(w) -> bool:
    return isinstance(w, dict) and LEAF_KEYS <= set(w) and set(w) <= LEAF_KEYS | {"l", "r"}


def leaf(t: Tracked) -> dict:
    out = {"v": t.value, "p": t.prov, "s": t.source, "t": t.tainted}
    if t.lines:
        out["l"] = list(t.lines)
    if t.rel:
        out["r"] = t.rel
    return out


def to_wire(value, line: int = 0):
    """Interpreter value -> JSON for the gate. Documents and whole records can't be sent."""
    if isinstance(value, Tracked):
        return leaf(value)
    if isinstance(value, Pick):
        return {"pick": value.group, "options": [leaf(o) if o is not None else None for o in value.options]}
    if isinstance(value, list):
        return [to_wire(v, line) for v in value]
    if isinstance(value, dict):
        return {str(k): to_wire(v, line) for k, v in value.items()}
    if isinstance(value, (Record, RecordChoice)):
        raise ScriptError("a whole record can't be an argument; use one of its fields (rec.field)", line)
    if isinstance(value, DocRef):
        raise ScriptError("a document can't be an argument; extract values with qllm_extract", line)
    if value is None or isinstance(value, (str, int, float, bool)):
        return leaf(Tracked(value))
    raise ScriptError(f"a {type(value).__name__} can't be an argument", line)


def project(wire, choose: dict[str, int]):
    """Wire JSON -> plain JSON, taking option `choose[group]` (default 0) for each pick."""
    if isinstance(wire, dict) and "pick" in wire and "options" in wire:
        opt = wire["options"][choose.get(wire["pick"], 0)]
        return None if opt is None else opt["v"]
    if is_leaf(wire):
        return wire["v"]
    if isinstance(wire, list):
        return [project(w, choose) for w in wire]
    if isinstance(wire, dict):
        return {k: project(v, choose) for k, v in wire.items()}
    return wire


def leaves(wire, path: str = ""):
    """Yield (path, leaf-or-pick) for every value in wire JSON."""
    if isinstance(wire, dict) and ("pick" in wire or is_leaf(wire)):
        yield path, wire
    elif isinstance(wire, list):
        for i, w in enumerate(wire):
            yield from leaves(w, f"{path}[{i}]")
    elif isinstance(wire, dict):
        for k, v in wire.items():
            yield from leaves(v, f"{path}.{k}" if path else k)


__all__ = ["CONFIG", "DocList", "DocRef", "LEAF_KEYS", "is_leaf", "LITERAL", "Pick", "Record", "RecordChoice", "ScriptError", "TOOL", "Tracked",
           "UNTRUSTED", "leaf", "leaves", "project", "to_wire"]
