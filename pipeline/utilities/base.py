"""The contract every utility implements.

A utility never talks to a model, a process or the network itself:
- the graph calls the planner model with the utility's prompt and schema;
- the utility checks and prepares calls in plain code;
- effects go through `Sinks`.
See .agents/skills/adding-a-utility/SKILL.md.
"""
from __future__ import annotations

from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Protocol

from ..core.provenance import Value

if TYPE_CHECKING:
    from ..graph.session import Session


# ---- validate() results ------------------------------------------------------
@dataclass
class Ok:
    pass


@dataclass
class Missing:
    """Ask the user for something. `question` uses tokens, never raw addresses."""
    fields: list[str]
    question: str


@dataclass
class Confirm:
    """Ask a yes/no question. On yes, `on_yes` is merged into the call and `flag` is recorded."""
    flag: str
    question: str
    on_yes: dict = field(default_factory=dict)
    on_no: dict | None = None               # None means "no" cancels the task
    answers: dict[str, dict] = field(default_factory=dict)  # other accepted replies, e.g. {"alice": {...}}
    flag_no: str | None = None              # flag recorded on "no" (default: same as `flag`)


@dataclass
class NeedsRead:
    """The call uses a reader handle; the graph runs the reader and asks the user to pick."""
    handle: str
    reader: str


Check = Ok | Missing | Confirm | NeedsRead


# ---- prepare() / execute() ----------------------------------------------------
@dataclass
class PreparedAction:
    utility: str
    args: dict[str, Value]          # checked by core.flow_policy against the manifest
    payload: dict                   # what the sink receives
    notes: list[str] = field(default_factory=list)
    effectful: bool = True


@dataclass
class Outcome:
    status: str                     # "done" | "stopped" | "failed"
    message: str


class Utility(Protocol):
    def merge(self, pending: list[dict] | None, planner_output: dict, session: "Session") -> list[dict]: ...
    def validate(self, call: dict, flags: set[str], session: "Session") -> Check: ...
    def prepare(self, call: dict, flags: set[str], session: "Session") -> PreparedAction: ...
    def describe(self, action: PreparedAction, session: "Session") -> str: ...
    def execute(self, action: PreparedAction, session: "Session") -> Outcome: ...
