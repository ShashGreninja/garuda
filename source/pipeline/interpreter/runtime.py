"""Run a P-LLM program: a small subset of Python, walked node by node. Never exec/eval.

Allowed:
    statements   x = expr | call(...) | for x in expr: ... | if expr: ... else: ... | pass
    expressions  literals (str, int, float, bool, None), names, lists, dicts with string keys,
                 calls to catalog tools and intents (keyword or positional arguments),
                 rec.field on a record, x[0] / x["k"], one-generator list comprehensions,
                 comparisons, and / or / not, len()
Refused: imports, def, class, lambda, while, try, with, attribute access on anything
but a record, dunder names, f-strings, arithmetic, *args / **kwargs, assignment to
anything but a plain name.

Limits: script size, statement count, evaluation steps, loop iterations, requests.

Conditions (D50): `if read_balance("savings") > 1: ... else: ...` (also weekly_left(payee) and
insight_value(sql)). A read handle may appear only as one side of the comparison that is an
`if` test, against a number literal. The interpreter never learns the value: it runs BOTH
branches, records each request with the branch it sits in (`Emitted.path`) and the condition
in `conds`, and the gate releases a `plan` the wallet evaluates. Variables set inside a branch
end with it, so nothing outside the `if` depends on which branch runs.

Information-flow rules (CaMeL):
- every value carries provenance (values.py); untrusted values come only from qllm_extract;
- an `if` or comprehension filter may not branch on an untrusted value, so document
  content can't choose which requests are made;
- nor may a document's record count (D118): the records of a `many` schema are a DocList, whose
  len() is untrusted and whose truth can't be tested; a value a loop or comprehension over one
  writes counts as read from the document, and no intent may be called inside such a loop
  (one call with lists does the same, and its values are confirmed);
- intent calls are checked against the intent's pydantic model at the call (with every
  pick option), so a wrong shape stops the program at its line, before anything is sent.
"""
from __future__ import annotations

import ast
import hashlib
import re
from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import Callable

from ..catalog import intents as intent_models
from ..core import telemetry
from ..catalog.spec import CONDITION_ARGS, INTENTS, TOOLS
from ..core.doc_contract import RELIABILITY, LineTag, worst
from ..core.errors import PipelineError
from .schema_types import SchemaSpec
from .values import (CONFIG, TOOL, UNTRUSTED, DocList, DocRef, Pick, Record, RecordChoice, ScriptError, Tracked,
                     project, to_wire)

MAX_SCRIPT_CHARS = 6000
MAX_STATEMENTS = 80
MAX_STEPS = 20_000
MAX_LOOP = 100
MAX_REQUESTS = 8          # a `sequence` holds at most 8 steps (ENGINE-SOCKET)
MAX_EXTRACTS = 6
AMOUNT_FIELDS = {"amounts", "caps", "amount", "deposit", "gas", "tx_cap", "weekly_cap"}

_ALLOWED = (
    ast.Module, ast.Assign, ast.Expr, ast.For, ast.If, ast.Pass,
    ast.Constant, ast.Name, ast.Load, ast.Store, ast.List, ast.Dict, ast.Call, ast.keyword,
    ast.Attribute, ast.Subscript, ast.ListComp, ast.comprehension,
    ast.Compare, ast.Eq, ast.NotEq, ast.Lt, ast.LtE, ast.Gt, ast.GtE, ast.In, ast.NotIn,
    ast.BoolOp, ast.And, ast.Or, ast.UnaryOp, ast.Not, ast.USub,
)
_BUILTINS = {"len"}
_TOKEN = re.compile(r"<ADDR_([0-9]{1,3})>")
_WEB = re.compile(r"\$web[0-9]{1,3}")
_COND_OPS = {ast.Gt: ">", ast.GtE: ">=", ast.Lt: "<", ast.LtE: "<=", ast.Eq: "==", ast.NotEq: "!="}
_FLIP = {">": "<", ">=": "<=", "<": ">", "<=": ">=", "==": "==", "!=": "!="}
_DECIMAL = re.compile(r"^-?[0-9]+(?:\.[0-9]{1,18})?$")


@dataclass(frozen=True)
class ReadHandle:
    """A value only the wallet will read (a balance, a cap left, a query's first cell). Not data:
    the program can only compare it with a literal in an `if` test."""
    read: str             # "balance" | "weekly_left" | "sql"
    arg: str              # "wallet" | "payee" | "sql"
    value: Tracked


@dataclass(frozen=True)
class Condition:
    handle: ReadHandle
    op: str
    value: Tracked        # a decimal string


@dataclass
class Deps:
    """What the program can reach. Real ones are built in __main__; tests pass fakes."""
    parse_document: Callable[[str], DocRef]
    extract: Callable[[DocRef, SchemaSpec], list[dict]]
    default_payer: str | None = None
    wallets: tuple[str, ...] = ()
    now: Callable[[], datetime] = lambda: datetime.now(timezone.utc)


@dataclass
class Emitted:
    intent: str
    args: dict            # wire JSON (values.to_wire)
    line: int
    docs: list[str] = field(default_factory=list)
    path: list[list[str]] = field(default_factory=list)   # [[condition id, "then" | "else"], ...], outermost first


@dataclass
class Program:
    script: str
    schemas: dict[str, SchemaSpec]


def check(script: str) -> ast.Module:
    """Parse and check the script against the allowed subset. Raises ScriptError (E_SCRIPT_REJECTED)."""
    if not isinstance(script, str) or not script.strip():
        raise ScriptError("the program is empty", code="E_SCRIPT_REJECTED")
    if len(script) > MAX_SCRIPT_CHARS:
        raise ScriptError(f"the program is longer than {MAX_SCRIPT_CHARS} characters", code="E_SCRIPT_REJECTED")
    try:
        tree = ast.parse(script, mode="exec")
    except SyntaxError as exc:
        raise ScriptError("it isn't valid program syntax", exc.lineno or 0, "E_SCRIPT_REJECTED") from None
    count = 0
    known = set(TOOLS) | set(INTENTS) | _BUILTINS
    handles = {n for n, t in TOOLS.items() if t.condition}
    allowed = _condition_calls(tree, handles)
    for node in ast.walk(tree):
        line = getattr(node, "lineno", 0)
        if not isinstance(node, _ALLOWED):
            raise ScriptError(f"'{type(node).__name__}' isn't allowed in a program", line, "E_SCRIPT_REJECTED")
        if isinstance(node, ast.stmt):
            count += 1
        if isinstance(node, ast.Name) and node.id.startswith("_"):
            raise ScriptError("names may not start with _", line, "E_SCRIPT_REJECTED")
        if isinstance(node, ast.Attribute) and node.attr.startswith("_"):
            raise ScriptError("fields may not start with _", line, "E_SCRIPT_REJECTED")
        if isinstance(node, ast.Assign) and (len(node.targets) != 1 or not isinstance(node.targets[0], ast.Name)):
            raise ScriptError("assign to one plain name", line, "E_SCRIPT_REJECTED")
        if isinstance(node, ast.For) and (not isinstance(node.target, ast.Name) or node.orelse):
            raise ScriptError("a loop is 'for name in list:' with no else", line, "E_SCRIPT_REJECTED")
        if isinstance(node, ast.comprehension) and (not isinstance(node.target, ast.Name) or node.is_async):
            raise ScriptError("a comprehension is '[expr for name in list]'", line, "E_SCRIPT_REJECTED")
        if isinstance(node, ast.ListComp) and len(node.generators) != 1:
            raise ScriptError("a comprehension has one 'for'", line, "E_SCRIPT_REJECTED")
        if isinstance(node, ast.Call):
            if not isinstance(node.func, ast.Name) or node.func.id not in known:
                raise ScriptError("only catalog tools and intents can be called", line, "E_SCRIPT_REJECTED")
            if any(k.arg is None for k in node.keywords) or any(isinstance(a, ast.Starred) for a in node.args):
                raise ScriptError("*args and **kwargs aren't allowed", line, "E_SCRIPT_REJECTED")
            if node.func.id in handles and id(node) not in allowed:
                raise ScriptError(f"{node.func.id}() is used only as 'if {node.func.id}(...) > <number>:'", line,
                                  "E_SCRIPT_REJECTED")
        if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Store) and node.id in known:
            raise ScriptError(f"'{node.id}' is a tool name and can't be assigned", line, "E_SCRIPT_REJECTED")
        if isinstance(node, ast.Constant) and not (node.value is None or isinstance(node.value, (str, int, float, bool))):
            raise ScriptError("only text, numbers, booleans and None are literals", line, "E_SCRIPT_REJECTED")
        if isinstance(node, ast.Dict) and any(not (isinstance(k, ast.Constant) and isinstance(k.value, str)) for k in node.keys):
            raise ScriptError("dict keys are text literals", line, "E_SCRIPT_REJECTED")
    if count > MAX_STATEMENTS:
        raise ScriptError(f"the program has more than {MAX_STATEMENTS} statements", code="E_SCRIPT_REJECTED")
    return tree


def _condition_calls(tree: ast.Module, handles: set[str]) -> set[int]:
    """The read-handle calls that sit where they may: one side of an `if` test comparing it with a
    number literal (>, >=, <, <=, ==, !=)."""
    def is_handle(n):
        return isinstance(n, ast.Call) and isinstance(n.func, ast.Name) and n.func.id in handles

    def is_number(n):
        if isinstance(n, ast.UnaryOp) and isinstance(n.op, ast.USub):
            n = n.operand
        return isinstance(n, ast.Constant) and isinstance(n.value, (int, float, str)) and not isinstance(n.value, bool)

    out = set()
    for node in ast.walk(tree):
        t = node.test if isinstance(node, ast.If) else None
        if not (isinstance(t, ast.Compare) and len(t.ops) == 1 and type(t.ops[0]) in _COND_OPS):
            continue
        left, right = t.left, t.comparators[0]
        if is_handle(left) and is_number(right):
            out.add(id(left))
        elif is_handle(right) and is_number(left):
            out.add(id(right))
    return out


class Interpreter:
    def __init__(self, program: Program, deps: Deps):
        self.program = program
        self.deps = deps
        self.vars: dict[str, object] = {}
        self.steps = 0
        self.extracts = 0
        self.emitted: list[Emitted] = []
        self.docs: dict[str, DocRef] = {}
        self.groups: dict[str, dict] = {}
        self.conds: dict[str, dict] = {}
        self.path: list[list[str]] = []
        self.doc_loops: list[DocList] = []   # the DocLists the running loops and comprehensions go over (D118)

    # ---- entry -----------------------------------------------------------------------------
    def run(self) -> list[Emitted]:
        tree = check(self.program.script)
        for stmt in tree.body:
            self._stmt(stmt)
        return self.emitted

    def _tick(self, node) -> None:
        self.steps += 1
        if self.steps > MAX_STEPS:
            raise ScriptError("the program ran too long", getattr(node, "lineno", 0))

    # ---- statements ----------------------------------------------------------------------
    def _stmt(self, node: ast.stmt) -> None:
        self._tick(node)
        if isinstance(node, ast.Pass):
            return
        if isinstance(node, ast.Assign):
            value = self._expr(node.value)
            if self.doc_loops:
                # Set or not, and to what, depends on how many records the document has.
                value = _taint(value, self.doc_loops[-1])
            self.vars[node.targets[0].id] = value
            return
        if isinstance(node, ast.Expr):
            self._expr(node.value)
            return
        if isinstance(node, ast.For):
            items = self._iterable(self._expr(node.iter), node.lineno)
            if isinstance(items, DocList):
                self.doc_loops.append(items)
            try:
                for item in items:
                    self.vars[node.target.id] = item
                    for s in node.body:
                        self._stmt(s)
            finally:
                if isinstance(items, DocList):
                    self.doc_loops.pop()
            if isinstance(items, DocList):
                # With no records the loop doesn't run and these keep their old values: that too is
                # the document's choice, so they are its values whether or not the loop ran.
                self._taint_names(_assigned(node), items)
            return
        if isinstance(node, ast.If):
            test = self._expr(node.test)
            if isinstance(test, Condition):
                self._branches(test, node)
                return
            branch = node.body if self._truth(test, node.lineno) else node.orelse
            for s in branch:
                self._stmt(s)
            return
        raise ScriptError("unsupported statement", node.lineno)  # pragma: no cover - check() refuses it

    def _taint_names(self, names: set[str], doc: DocList) -> None:
        for name in names & set(self.vars):
            self.vars[name] = _taint(self.vars[name], doc)

    def _branches(self, cond: Condition, node: ast.If) -> None:
        """Plan both branches; the wallet runs one. Names set in a branch don't outlive it."""
        cid = f"c{len(self.conds) + 1}"
        self.conds[cid] = {"read": cond.handle.read, "args": {cond.handle.arg: to_wire(cond.handle.value)},
                           "op": cond.op, "value": to_wire(cond.value), "line": node.lineno}
        saved = dict(self.vars)
        for branch, body in (("then", node.body), ("else", node.orelse)):
            self.path.append([cid, branch])
            for s in body:
                self._stmt(s)
            self.path.pop()
            self.vars = dict(saved)

    # ---- expressions ---------------------------------------------------------------------
    def _expr(self, node: ast.expr):
        self._tick(node)
        line = getattr(node, "lineno", 0)
        if isinstance(node, ast.Constant):
            return Tracked(node.value)
        if isinstance(node, ast.Name):
            if node.id not in self.vars:
                raise ScriptError(f"'{node.id}' is used before it is set", line)
            return self.vars[node.id]
        if isinstance(node, ast.List):
            return [self._expr(e) for e in node.elts]
        if isinstance(node, ast.Dict):
            return {k.value: self._expr(v) for k, v in zip(node.keys, node.values)}
        if isinstance(node, ast.Attribute):
            return self._field(self._expr(node.value), node.attr, line)
        if isinstance(node, ast.Subscript):
            return self._index(self._expr(node.value), self._expr(node.slice), line)
        if isinstance(node, ast.ListComp):
            gen = node.generators[0]
            items = self._iterable(self._expr(gen.iter), line)
            doc = items if isinstance(items, DocList) else None
            out = []
            if doc is not None:
                self.doc_loops.append(doc)
            try:
                for item in items:
                    self.vars[gen.target.id] = item
                    if all(self._truth(self._expr(c), line) for c in gen.ifs):
                        elt = self._expr(node.elt)
                        # One element per record: even a literal here says how many records there are.
                        out.append(_taint(elt, doc) if doc is not None else elt)
            finally:
                if doc is not None:
                    self.doc_loops.pop()
            if doc is not None:
                self._taint_names({gen.target.id}, doc)
            return doc.like(out) if doc is not None else out
        if isinstance(node, ast.Compare):
            return self._compare(node, line)
        if isinstance(node, ast.BoolOp):
            truths = [self._truth(self._expr(v), line) for v in node.values]
            return Tracked(all(truths) if isinstance(node.op, ast.And) else any(truths))
        if isinstance(node, ast.UnaryOp):
            v = self._expr(node.operand)
            if isinstance(node.op, ast.Not):
                return Tracked(not self._truth(v, line))
            if isinstance(v, Tracked) and isinstance(v.value, (int, float)) and not isinstance(v.value, bool):
                return Tracked(-v.value, v.prov, v.source, v.tainted)
            raise ScriptError("'-' goes before a number", line)
        if isinstance(node, ast.Call):
            return self._call(node, line)
        raise ScriptError("unsupported expression", line)  # pragma: no cover

    def _iterable(self, value, line: int) -> list:
        if isinstance(value, list):
            if len(value) > MAX_LOOP:
                raise ScriptError(f"a loop may run at most {MAX_LOOP} times", line)
            return value
        raise ScriptError("only a list can be looped over", line)

    def _truth(self, value, line: int) -> bool:
        if isinstance(value, Tracked):
            if value.untrusted:
                raise ScriptError("the program may not branch on a value read from a document", line)
            return bool(value.value)
        if isinstance(value, (Pick, Record, RecordChoice, DocRef, DocList)):
            # A DocList's truth is whether the document stated any record (D118).
            raise ScriptError("the program may not branch on document content", line)
        if isinstance(value, (list, dict)):
            return bool(value)
        raise ScriptError("can't test that value", line)  # pragma: no cover

    def _compare(self, node: ast.Compare, line: int) -> Tracked:
        if len(node.ops) != 1:
            raise ScriptError("compare two values at a time", line)
        left, right = self._expr(node.left), self._expr(node.comparators[0])
        if isinstance(left, ReadHandle) or isinstance(right, ReadHandle):
            return _condition(left, right, node.ops[0], line)
        tainted = any(_is_untrusted(v) for v in (left, right))
        lv, rv = _plain(left, line), _plain(right, line)
        op = node.ops[0]
        try:
            result = {
                ast.Eq: lambda: lv == rv, ast.NotEq: lambda: lv != rv,
                ast.Lt: lambda: lv < rv, ast.LtE: lambda: lv <= rv,
                ast.Gt: lambda: lv > rv, ast.GtE: lambda: lv >= rv,
                ast.In: lambda: lv in rv, ast.NotIn: lambda: lv not in rv,
            }[type(op)]()
        except TypeError:
            raise ScriptError("those values can't be compared", line) from None
        return Tracked(bool(result), UNTRUSTED if tainted else "literal", "a comparison", tainted)

    def _field(self, obj, name: str, line: int):
        if isinstance(obj, Record):
            if name not in obj.fields:
                raise ScriptError(f"the record has no field '{name}'", line)
            return obj.fields[name]
        if isinstance(obj, RecordChoice):
            if name not in obj.candidates[0].fields:
                raise ScriptError(f"the record has no field '{name}'", line)
            return Pick(obj.group, tuple(c.fields.get(name) for c in obj.candidates))
        raise ScriptError("'.field' works only on a record from qllm_extract", line)

    def _index(self, obj, key, line: int):
        k = key.value if isinstance(key, Tracked) else None
        if isinstance(key, Tracked) and key.untrusted:
            raise ScriptError("an index may not come from a document", line)
        if isinstance(obj, list) and isinstance(k, int) and not isinstance(k, bool):
            if not -len(obj) <= k < len(obj):
                raise ScriptError("list index out of range", line)
            return obj[k]
        if isinstance(obj, dict) and isinstance(k, str):
            if k not in obj:
                raise ScriptError(f"no key '{k}'", line)
            return obj[k]
        if isinstance(obj, (Record, RecordChoice)) and isinstance(k, str):
            return self._field(obj, k, line)
        raise ScriptError("bad index", line)

    # ---- calls -----------------------------------------------------------------------------
    def _call(self, node: ast.Call, line: int):
        name = node.func.id
        args = [self._expr(a) for a in node.args]
        kwargs = {k.arg: self._expr(k.value) for k in node.keywords}
        if name == "len":
            if len(args) != 1 or kwargs or not isinstance(args[0], list):
                raise ScriptError("len() takes one list", line)
            if isinstance(args[0], DocList):
                return args[0].tracked(len(args[0]))   # the document decided this number (D118)
            return Tracked(len(args[0]))
        if name in INTENTS:
            if args:
                raise ScriptError(f"{name}() takes keyword arguments only", line)
            return self._emit(name, kwargs, line)
        tool = TOOLS[name]
        if not tool.available:
            raise ScriptError(f"{name}() isn't available", line, "E_SCRIPT_REJECTED")
        if tool.condition:
            return self._read_handle(name, args, kwargs, line)
        with telemetry.span("interpreter.tool", **{"tool.name": name}):
            return getattr(self, f"_tool_{name}")(args, kwargs, line)

    def _read_handle(self, name: str, args, kwargs, line: int) -> ReadHandle:
        read, arg, _kind = CONDITION_ARGS[name]
        vals = list(args) + [v for k, v in kwargs.items() if k == arg]
        if len(vals) > 1 or set(kwargs) - {arg}:
            raise ScriptError(f"{name}() takes one argument, {arg}", line)
        value = vals[0] if vals else None
        if _is_untrusted(value):
            raise ScriptError("a condition may not read a value from a document", line)
        if read == "balance" and (value is None or (isinstance(value, Tracked) and value.value is None)):
            payer = self.deps.default_payer or (self.deps.wallets[0] if len(self.deps.wallets) == 1 else None)
            if payer is None:
                raise ScriptError("no wallet was named and there is no default wallet", line, "E_PLAN_REJECTED")
            value = Tracked(payer, CONFIG, "your default wallet")
        if not isinstance(value, Tracked) or not isinstance(value.value, str) or not value.value.strip():
            raise ScriptError(f"{name}() takes one text argument, {arg}", line)
        verify = {"balance": intent_models.check_name,
                  "weekly_left": lambda v: intent_models.check_payee(_stand_in(v)),
                  "sql": lambda v: intent_models.parse_output({"intent": "insight", "requested_at": 0, "sql": v}),
                  }[read]
        try:
            verify(value.value)
        except ValueError as exc:
            raise ScriptError(f"{name}(): {exc}", line) from None
        return ReadHandle(read, arg, value)

    def _tool_today(self, args, kwargs, line):
        if args or kwargs:
            raise ScriptError("today() takes no arguments", line)
        return Tracked(self.deps.now().date().isoformat(), TOOL, "today's date")

    def _tool_parse_document(self, args, kwargs, line):
        handle = _one_text(args, kwargs, "handle", "parse_document", line)
        if handle.startswith("$web"):
            raise ScriptError('web pages are read with fetch_web("$web1")', line)
        return self._source(handle, line)

    def _tool_fetch_web(self, args, kwargs, line):
        handle = _one_text(args, kwargs, "handle", "fetch_web", line)
        if not handle.startswith("$web"):
            raise ScriptError('fetch_web takes a web page handle like "$web1", never an address', line)
        return self._source(handle, line)

    def _source(self, handle: str, line: int):
        """The DocRef for an attached document, web page or paste (checked when it came in)."""
        if handle in self.docs:
            return self.docs[handle]
        try:
            doc = self.deps.parse_document(handle)
        except PipelineError as exc:
            raise _as_script_error(exc, line) from None
        self.docs[handle] = doc
        return doc

    def _tool_qllm_extract(self, args, kwargs, line):
        if len(args) + len(kwargs) != 2:
            raise ScriptError('qllm_extract(doc, "schema name") takes two arguments', line)
        doc = args[0] if args else kwargs.get("doc")
        schema_arg = args[1] if len(args) > 1 else kwargs.get("schema")
        if not isinstance(doc, DocRef):
            raise ScriptError("qllm_extract's first argument is a parsed document", line)
        if not isinstance(schema_arg, Tracked) or not isinstance(schema_arg.value, str):
            raise ScriptError("qllm_extract's second argument is a schema name", line)
        spec = self.program.schemas.get(schema_arg.value)
        if spec is None:
            raise ScriptError(f"no schema named '{schema_arg.value}' was declared", line)
        self.extracts += 1
        if self.extracts > MAX_EXTRACTS:
            raise ScriptError(f"at most {MAX_EXTRACTS} extractions per program", line)
        try:
            rows = self.deps.extract(doc, spec)
        except PipelineError as exc:
            raise _as_script_error(exc, line) from None
        source = f"{doc.name}"
        tag_of = {int(ln["line"]): ln["tag"] for ln in doc.lines}

        def tracked(row, k, v):
            nums = tuple(getattr(row, "sources", {}).get(k, ()))
            rel = worst(RELIABILITY[LineTag(tag_of[n])] for n in nums if n in tag_of).value if nums else ""
            return Tracked(v, UNTRUSTED, source, doc.tainted, doc.handle, nums, rel)

        records = [Record({k: tracked(r, k, v) for k, v in r.items()}, source, doc.handle, doc.tainted)
                   for r in rows]
        if spec.many:
            return DocList(records[:MAX_LOOP], source, doc.handle, doc.tainted)
        if len(records) == 1:
            return records[0]
        group = f"g{len(self.groups) + 1}"
        self.groups[group] = {"doc": doc.handle, "candidates": [{k: v.value for k, v in r.fields.items()} for r in records]}
        return RecordChoice(group, tuple(records), doc.handle)

    def _emit(self, intent: str, kwargs: dict, line: int):
        if self.doc_loops:
            # How many requests (and whether any) would be the document's choice (D118).
            raise ScriptError(f"{intent}() can't be called once per record of a document; make one call with lists, "
                              f"e.g. pay(payees=[r.address for r in rows], amounts=[r.amount for r in rows])", line)
        spec = INTENTS[intent]
        allowed = {f.name for f in spec.fields}
        extra = set(kwargs) - allowed
        if extra:
            raise ScriptError(f"{intent}() has no argument '{sorted(extra)[0]}'", line)
        pf = spec.payer_field
        closes = intent == "request" and _plain_or_none(kwargs.get("action")) not in (None, "create")
        if spec.payer and not closes and _plain_or_none(kwargs.get(pf)) is None:
            payer = self.deps.default_payer or (self.deps.wallets[0] if len(self.deps.wallets) == 1 else None)
            if payer is None:
                raise ScriptError("no wallet was named and there is no default wallet", line, "E_PLAN_REJECTED")
            kwargs[pf] = Tracked(payer, CONFIG, "your default wallet")
        kwargs = {k: v for k, v in kwargs.items() if not (isinstance(v, Tracked) and v.value is None)}
        for k in AMOUNT_FIELDS & set(kwargs):
            kwargs[k] = _amount_text(kwargs[k])
        if intent == "directory" and isinstance(kwargs.get("changes"), list):
            kwargs["changes"] = [{ck: (_amount_text(cv) if ck in ("tx_cap", "weekly_cap") else cv)
                                  for ck, cv in c.items()} if isinstance(c, dict) else c
                                 for c in kwargs["changes"]]
        wire = {k: to_wire(v, line) for k, v in kwargs.items()}
        docs = sorted(set(_doc_handles(kwargs)))
        _validate(intent, wire, self.groups, line)
        if len(self.emitted) >= MAX_REQUESTS:
            raise ScriptError(f"a program may make at most {MAX_REQUESTS} requests", line)
        self.emitted.append(Emitted(intent, wire, line, docs, [list(p) for p in self.path]))
        return Tracked(None)


def _condition(left, right, op: ast.cmpop, line: int) -> Condition:
    """`handle <op> literal` (either way round) -> a Condition with a decimal string."""
    if isinstance(left, ReadHandle) and isinstance(right, ReadHandle):
        raise ScriptError("compare a read with a number, not with another read", line)
    sym = _COND_OPS.get(type(op))
    if sym is None:
        raise ScriptError("a condition compares with >, >=, <, <=, == or !=", line)
    handle, lit = (left, right) if isinstance(left, ReadHandle) else (right, left)
    if handle is right:
        sym = _FLIP[sym]
    v = lit.value if isinstance(lit, Tracked) and not lit.untrusted else None
    text = repr(v) if isinstance(v, float) else str(v) if isinstance(v, (int, str)) and not isinstance(v, bool) else ""
    if not _DECIMAL.fullmatch(text):
        raise ScriptError("a condition compares with a plain decimal number like 1 or 0.5", line)
    return Condition(handle, sym, Tracked(text, lit.prov, lit.source))


def _validate(intent: str, wire: dict, groups: dict, line: int) -> None:
    """The intent's model must accept the call for every pick option."""
    picks = {g for g in _pick_groups(wire)}
    choices = [{}] + [{g: i} for g in picks for i in range(len(groups.get(g, {}).get("candidates", [1])))]
    for choose in choices:
        plain = {"intent": intent, "requested_at": 0, **_stand_in(project(wire, choose))}
        try:
            intent_models.parse_output(plain)
        except ValueError as exc:
            raise ScriptError(f"{intent}(): {exc}", line) from None


def _stand_in(value):
    """<ADDR_n> tokens -> a distinct placeholder address, $webN -> a placeholder URL, for shape
    checks only. The interpreter never sees what the user typed; the gate swaps it in."""
    if isinstance(value, str):
        if _WEB.fullmatch(value.strip()):
            return "https://stand-in.invalid/"
        m = _TOKEN.fullmatch(value.strip())
        return "0x" + format(int(m.group(1)), "x").rjust(40, "0") if m else value
    if isinstance(value, list):
        return [_stand_in(v) for v in value]
    if isinstance(value, dict):
        return {k: _stand_in(v) for k, v in value.items()}
    return value


def _pick_groups(wire):
    if isinstance(wire, dict) and "pick" in wire and "options" in wire:
        yield wire["pick"]
    elif isinstance(wire, list):
        for w in wire:
            yield from _pick_groups(w)
    elif isinstance(wire, dict):
        for v in wire.values():
            yield from _pick_groups(v)


def _doc_handles(value):
    if isinstance(value, Tracked):
        if value.untrusted and value.doc:
            yield value.doc
    elif isinstance(value, Pick):
        for o in value.options:
            yield from _doc_handles(o)
    elif isinstance(value, list):
        for v in value:
            yield from _doc_handles(v)
    elif isinstance(value, dict):
        for v in value.values():
            yield from _doc_handles(v)


def _amount_text(value):
    """Amounts are decimal strings; a model often writes 0.01 as a number. Exact conversion only."""
    if isinstance(value, list):
        return [_amount_text(v) for v in value]
    if isinstance(value, Tracked) and isinstance(value.value, (int, float)) and not isinstance(value.value, bool):
        text = repr(value.value) if isinstance(value.value, float) else str(value.value)
        if "e" in text.lower():
            return value
        return Tracked(text, value.prov, value.source, value.tainted)
    return value


def _assigned(loop: ast.For) -> set[str]:
    """Every name a loop can set: its target and each assignment or inner loop target in its body."""
    names = {loop.target.id}
    for n in ast.walk(loop):
        if isinstance(n, ast.Name) and isinstance(n.ctx, ast.Store):
            names.add(n.id)
    return names


def _taint(value, doc: DocList):
    """`value` as written under a loop over `doc`'s records (D118): its trusted scalars become
    untrusted, from that document. Document values keep their own provenance."""
    if isinstance(value, Tracked):
        return value if value.untrusted else doc.tracked(value.value)
    if isinstance(value, DocList):
        return value.like(_taint(v, doc) for v in value)
    if isinstance(value, list):
        return [_taint(v, doc) for v in value]
    if isinstance(value, dict):
        return {k: _taint(v, doc) for k, v in value.items()}
    return value                  # records, picks and documents are already the document's


def _is_untrusted(v) -> bool:
    if isinstance(v, DocList):
        return True               # even empty: that it is empty is the document's
    if isinstance(v, Tracked):
        return v.untrusted
    if isinstance(v, list):
        return any(_is_untrusted(x) for x in v)
    return isinstance(v, (Pick, Record, RecordChoice, DocRef))


def _plain(v, line: int):
    if isinstance(v, Tracked):
        return v.value
    if isinstance(v, list):
        return [_plain(x, line) for x in v]
    raise ScriptError("only plain values can be compared", line)


def _plain_or_none(v):
    return v.value if isinstance(v, Tracked) else v


def _one_text(args, kwargs, key, fn, line) -> str:
    vals = list(args) + list(kwargs.values())
    if len(vals) != 1 or not isinstance(vals[0], Tracked) or not isinstance(vals[0].value, str):
        raise ScriptError(f"{fn}() takes one text argument", line)
    return vals[0].value


def _as_script_error(exc: PipelineError, line: int) -> ScriptError:
    err = ScriptError(exc.message, line, exc.code)
    err.pipeline_error = exc
    return err


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(65536), b""):
            h.update(block)
    return h.hexdigest()


__all__ = ["Deps", "Emitted", "Interpreter", "Program", "check", "sha256_file"]
