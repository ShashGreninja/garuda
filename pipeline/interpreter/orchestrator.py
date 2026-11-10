"""Interpreter: a plain state machine that resolves a Plan into labelled actions.

It does not sign or send. It resolves references, attaches provenance,
enforces literal grounding, and hands typed actions to the stage-4 gate (policy,
calldata checks, simulation). Anything doubtful fails closed.

The only model it ever calls is the Q-LLM, and only from the `extract_record`
step. Document text lives in `State.documents` and goes nowhere else.
"""
from __future__ import annotations

import re
from dataclasses import dataclass, field
from decimal import Decimal, InvalidOperation
from typing import Union

from ..pllm.schema import (AskClarification, BulkTransfer, ContactRef, HandleRef,
                           RuleRef, UserLiteral)
from ..provenance import Prov, Value
from ..qllm.extract import (Backend, ExtractionConflict, NothingFound, QLLMError,
                            extract_record)
from .doc_checks import stated_totals_wei
from .plan import ExtractRecord, Plan, PrepareTransfer

WEI_PER = {"wei": Decimal(1), "gwei": Decimal(10) ** 9, "ETH": Decimal(10) ** 18}
ADDR_RE = re.compile(r"^0x[0-9a-fA-F]{40}$")
NUM_RE = re.compile(r"(?<![\w.])\d+(?:\.\d+)?(?![\w.])")


class PlanRejected(Exception):
  """Hard stop: the plan is unsafe or ungrounded."""


class NeedsClarification(Exception):
  """Soft stop: something is missing; ask the user."""


# ---- trusted / quarantined state --------------------------------------------
@dataclass
class Document:
  """Sanitized, chunked untrusted text. Only the Q-LLM ever reads `chunks`."""
  name: str                                    # for the approval screen
  chunks: list[str] = field(repr=False)        # kept out of logs and tracebacks
  tainted: bool = False                        # injection detectors flagged it
  taint_reasons: tuple[str, ...] = ()          # e.g. ("classifier: page 2",); never document text
  suspect_addresses: frozenset = frozenset()   # lower-case; next to "change the payee" text
  injection_score: float = 0.0                 # Injection Exposure Score, 0..1 (injection/score.py)


@dataclass
class Record:
  """One validated Q-LLM record. Fields were checked by code before storing."""
  fields: dict[str, str]
  source: str                 # e.g. "employees.pdf row 3"
  tainted: bool = False
  notes: tuple[str, ...] = ()  # warnings to show at approval, e.g. no checksum casing
  taint_reasons: tuple[str, ...] = ()        # copied from the Document
  suspect_addresses: frozenset = frozenset() # copied from the Document
  stated_totals_wei: frozenset = frozenset() # totals the document states (doc_checks)


@dataclass
class State:
  contacts: dict[str, str] = field(default_factory=dict)         # name -> address
  records: dict[str, Record] = field(default_factory=dict)       # "r1" -> Record
  lists: dict[str, list[str]] = field(default_factory=dict)      # "employees" -> ["r1",..]
  rules: dict[str, dict[str, Decimal]] = field(default_factory=dict)  # table -> key -> ETH
  documents: dict[str, Document] = field(default_factory=dict)   # "pdf" -> Document


# ---- outputs ----------------------------------------------------------------
@dataclass
class TransferAction:
  to: Value
  amount_wei: Value
  token: str = "ETH"
  flags: list[str] = field(default_factory=list)

  @property
  def needs_approval(self) -> bool:
      # Provenance rule: an untrusted/tainted sink value forces the approval screen.
      return not (self.to.trusted and self.amount_wei.trusted) or bool(self.flags)


@dataclass
class Clarification:
  question: str
  kind: str = "question"      # "document_problem" when the Q-LLM stage stopped the run


Action = Union[TransferAction, Clarification]


# ---- interpreter ------------------------------------------------------------
class Interpreter:
  MAX_ACTIONS = 50

  def __init__(self, prompt: str, state: State, qllm: Backend | None = None):
      self.prompt, self.state, self.qllm = prompt, state, qllm
      self.prompt_numbers = {Decimal(m) for m in NUM_RE.findall(prompt)}
      self._contacts_ci = {k.casefold(): (k, v) for k, v in state.contacts.items()}

  def run(self, plan: Plan) -> list[Action]:
      if not isinstance(plan, Plan):               # older pllm.schema.Plan objects
          plan = Plan.model_validate(plan.model_dump())
      out: list[Action] = []
      for step in plan.steps:
          try:
              if isinstance(step, ExtractRecord):
                  self._extract(step)
              elif isinstance(step, AskClarification):
                  out.append(Clarification(step.question))
              elif isinstance(step, PrepareTransfer):
                  out.append(self._transfer(step))
              elif isinstance(step, BulkTransfer):
                  out.extend(self._bulk(step))
              else:
                  raise PlanRejected("unknown step")
          except NeedsClarification as q:
              return [Clarification(str(q))]       # drop everything, ask once
          except (NothingFound, ExtractionConflict) as e:
              return [Clarification(str(e), kind="document_problem")]  # a human decides
          if len(out) > self.MAX_ACTIONS:
              raise PlanRejected(f"more than {self.MAX_ACTIONS} actions")
      return out

  # -- steps
  def _extract(self, s: ExtractRecord) -> None:
      """The one place a model is called: Q-LLM reads a document into a record."""
      doc = self.state.documents.get(s.source.lstrip("$"))
      if doc is None:
          raise PlanRejected(f"unknown document {s.source}")
      if s.into in self.state.records:
          raise PlanRejected(f"handle {s.into} already exists")
      if self.qllm is None:
          raise PlanRejected("this plan reads a document but no Q-LLM backend is configured")
      try:
          result = extract_record(doc.chunks, self.qllm, s.schema_name,
                                  source=doc.name, tainted=doc.tainted)
      except (NothingFound, ExtractionConflict):
          raise
      except QLLMError as e:                       # size limits, unknown schema
          raise PlanRejected(str(e)) from e
      rec = result.to_record()
      rec.taint_reasons = doc.taint_reasons
      rec.suspect_addresses = doc.suspect_addresses
      rec.stated_totals_wei = stated_totals_wei("\n".join(doc.chunks))
      self.state.records[s.into] = rec

  def _transfer(self, s: PrepareTransfer) -> TransferAction:
      to = self._recipient(s.to)
      amt = self._amount(s.amount, record=self._record_of(s.to))
      return TransferAction(to=to, amount_wei=amt, token=s.token,
                            flags=self._conflicts(to, self._record_of(s.to), amt))

  def _bulk(self, s: BulkTransfer) -> list[TransferAction]:
      name = s.over.ref.lstrip("$")
      if "." in name or name not in self.state.lists:
          raise PlanRejected(f"unknown list handle {s.over.ref}")
      acts = []
      for rid in self.state.lists[name]:
          rec = self.state.records[rid]
          addr = rec.fields.get(s.to_field, "")
          if not ADDR_RE.match(addr):
              raise PlanRejected(f"{rid}: malformed address")
          to = Value(addr, Prov.UNTRUSTED, rec.source, rec.tainted)
          acts.append(TransferAction(
              to=to, amount_wei=self._amount(s.amount, record=rec), token=s.token,
              flags=self._conflicts(to, rec)))
      if not acts:
          raise NeedsClarification("The list is empty. Which recipients did you mean?")
      return acts

  # -- reference resolution
  def _recipient(self, r) -> Value:
      if isinstance(r, ContactRef):
          hit = self._contacts_ci.get(r.ref.casefold())
          if not hit:
              raise NeedsClarification(f"I don't have a contact named '{r.ref}'.")
          return Value(hit[1], Prov.CONTACT, f"contact '{hit[0]}'")
      if isinstance(r, UserLiteral):
          if not ADDR_RE.match(r.value):
              raise PlanRejected("recipient literal is not a 0x address")
          if r.value.lower() not in self.prompt.lower():
              raise PlanRejected("recipient address does not appear in the user's prompt")
          return Value(r.value, Prov.USER, "typed in your request")
      if isinstance(r, HandleRef):
          rec = self._record_of(r)
          field_name = r.ref.split(".", 1)[1] if "." in r.ref else "address"
          addr = rec.fields.get(field_name, "")
          if not ADDR_RE.match(addr):
              raise PlanRejected(f"{r.ref}: malformed address")
          return Value(addr, Prov.UNTRUSTED, rec.source, rec.tainted)
      raise PlanRejected("unsupported recipient")

  def _record_of(self, r) -> Record | None:
      if isinstance(r, HandleRef):
          rid = r.ref.lstrip("$").split(".", 1)[0]
          if rid not in self.state.records:
              raise PlanRejected(f"unknown handle {r.ref}")
          return self.state.records[rid]
      return None

  def _amount(self, a, record: Record | None) -> Value:
      if isinstance(a, UserLiteral):
          try:
              d = Decimal(a.value)
          except InvalidOperation:
              raise PlanRejected(f"amount '{a.value}' is not a number")
          if d not in self.prompt_numbers:             # grounding: must be typed by the user
              raise PlanRejected(f"amount {a.value} does not appear in the user's prompt")
          if a.unit is None:
              raise NeedsClarification("Which unit is the amount in: ETH, gwei or wei?")
          return Value(self._to_wei(d, a.unit), Prov.USER, f"typed: {a.value} {a.unit}")
      if isinstance(a, RuleRef):
          table = self.state.rules.get(a.table)
          if table is None:
              raise PlanRejected(f"unknown rule table '{a.table}'")
          if record is None:
              raise PlanRejected("rule amount needs a record to key on")
          key = record.fields.get(a.key_field, "")
          if key not in table:                          # unknown role -> fail closed
              raise PlanRejected(f"no '{a.table}' entry for {a.key_field}='{key}'")
          return Value(self._to_wei(table[key], "ETH"), Prov.RULE,
                       f"local table {a.table}[{key}]", record.tainted)
      if isinstance(a, HandleRef):                      # amount read from a document record
          rec = self._record_of(a)
          try:
              d = Decimal(rec.fields.get("amount", ""))
          except InvalidOperation:
              raise PlanRejected(f"{a.ref}: record has no valid amount")
          unit = rec.fields.get("unit")
          if unit not in WEI_PER:
              raise PlanRejected(f"{a.ref}: record has no valid unit")
          return Value(self._to_wei(d, unit), Prov.UNTRUSTED, rec.source, rec.tainted)
      raise PlanRejected("unsupported amount")

  @staticmethod
  def _to_wei(d: Decimal, unit: str) -> int:
      wei = d * WEI_PER[unit]
      if wei != wei.to_integral_value() or wei <= 0:
          raise PlanRejected("amount must be a positive whole number of wei")
      return int(wei)

  def _conflicts(self, to: Value, rec: Record | None, amount: Value | None = None) -> list[str]:
      """Approval-screen flags. Built from resolved data and fixed text only, never document text."""
      flags = list(rec.notes) if rec else []
      if rec and (n := rec.fields.get("name")):
          hit = self._contacts_ci.get(n.casefold())
          if hit and hit[1].lower() != str(to.value).lower():
              flags.append(f"name '{n}' matches contact but address differs")
      if rec and rec.tainted:
          flags.append("document flagged as possible prompt injection ("
                       + "; ".join(rec.taint_reasons or ("detector",)) + ")")
      if rec and str(to.value).lower() in rec.suspect_addresses:
          flags.append("payee address appears next to text telling the reader to change or "
                       "extract the payee: check it against the sender")
      if (amount is not None and rec is not None and amount.prov is Prov.UNTRUSTED
              and rec.stated_totals_wei and amount.value not in rec.stated_totals_wei):
          flags.append("amount differs from the total stated in the document")
      return flags
