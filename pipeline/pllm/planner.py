"""The P-LLM: one call per user message, returning a chat reply or a program.

What it sees (all trusted or masked):
- its system prompt and the catalog (catalog/spec.py render());
- CONTEXT from the engine's `query context` (names only: wallets, payees with
  their tag, tags, network and provider, the networks with their provider names,
  mandate labels, pending count, payment request labels) plus the default
  wallet, today's date, attached document handles with their file type only
  (never the file name or content), and the engine's SQL schema for `insight`;
- the masked conversation (user messages and its own earlier replies; never a
  program's results, which go to the user only).

It is called once per message, with one retry when a program fails the interpreter's static checks.
Its output is validated against JSON Schema and the Pydantic model below before interpretation.
"""
from __future__ import annotations

import json
import re
from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import Literal

from langchain_core.messages import AIMessage, BaseMessage, HumanMessage
from pydantic import BaseModel, ConfigDict, Field, ValidationError, model_validator

from ..catalog.spec import render
from ..core import schemas
from ..core.errors import PipelineError
from ..core.paths import PIPELINE_DIR
from ..core.security.vault import CloudMasker
from ..devtools.flowtrace import point
from ..interpreter.runtime import check
from ..interpreter.values import ScriptError
from .batch import expand_shared_payment

SYSTEM, _, FINAL_SCOPE_CHECK = (
    (PIPELINE_DIR / "pllm" / "prompts" / "system.txt").read_text(encoding="utf-8")
    .partition("\n\nFINAL SCOPE CHECK\n")
)
OUTPUT_SCHEMA = "pllm/output.llm.json"


def compact_prompt(system: str) -> str:
    """Shorten only the static planner prefix. Preserve the whole wallet context."""
    prefix = f"{SYSTEM}\n\n{render()}\n\n"
    if not system.startswith(prefix):
        return system
    rules = SYSTEM.partition("\nEXAMPLES\n")[0]
    return f"{rules}\n\n{render(compact=True)}\n\n{system[len(prefix):]}"


class PllmOutput(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True)
    kind: Literal["chat", "program"]
    reply: str | None = Field(default=None, max_length=2000)
    script: str | None = Field(default=None, max_length=6000)
    schemas: dict | None = None

    @model_validator(mode="after")
    def _shape(self):
        if self.kind == "chat" and not (self.reply or "").strip():
            raise ValueError("a chat answer needs a reply")
        if self.kind == "program" and not (self.script or "").strip():
            raise ValueError("a program answer needs a script")
        return self


def payment_support(assets: list[str]) -> str:
    """What a payment or payment request can be in on this network, from the engine's `query
    context` assets (pipeline D121): code-written, so a chat reply can't contradict the engine."""
    known = [a for a in assets if isinstance(a, str)] or ["ETH"]
    return f"Payments and payment requests here support {', '.join(known)}."


def capabilities(assets: list[str]) -> str:
    return ("Market reference rates cover ETH, USDC, and USDT on any supported testnet. "
            f"{payment_support(assets)} A supported rate does not imply that an asset can be paid or sent.")


@dataclass
class PlannerContext:
    """Everything the P-LLM may know besides the conversation. Names only."""
    wallets: list[str] = field(default_factory=list)
    payees: list[dict] = field(default_factory=list)      # [{"name", "tag"}]
    tags: list[str] = field(default_factory=list)
    network: str = ""
    rpc: str = ""                                          # the active network's provider name
    networks: list[dict] = field(default_factory=list)    # [{"name", "rpcs": [provider names]}]
    requests: list[str] = field(default_factory=list)     # "alice #3: 0.5 ETH into savings"
    assets: list[str] = field(default_factory=list)       # what a payment can be in here: ["ETH", "USDT"]
    mandates: list[str] = field(default_factory=list)
    pending: int | None = None
    default_payer: str | None = None
    documents: dict[str, str] = field(default_factory=dict)   # handle -> ".pdf" | "web page" | "pasted text" | ...
    sql_schema: str = ""
    engine_note: str = ""

    def block(self, now: datetime | None = None) -> str:
        now = now or datetime.now(timezone.utc)
        lines = ["CONTEXT"]
        lines.append(f"WALLET CAPABILITIES: {capabilities(self.assets)}")
        if self.engine_note:
            lines.append(f"note: {self.engine_note}")
        lines.append(f"network: {self.network or 'unknown'}" + (f" (provider {self.rpc})" if self.rpc else ""))
        if self.networks:
            lines.append("networks and their providers: " + "; ".join(
                f"{n['name']} [{', '.join(n['rpcs']) or 'none'}]" for n in self.networks))
        if self.assets:
            lines.append(f"assets on this network: {', '.join(self.assets)}")
        lines.append(f"wallets: {', '.join(self.wallets) or '(none known)'}")
        lines.append(f"default wallet: {self.default_payer or '(none: ask which wallet if several)'}")
        payees = ", ".join(f"{p['name']} [{p['tag']}]" if p.get("tag") else p["name"] for p in self.payees)
        lines.append(f"saved payees: {payees or '(none)'}")
        lines.append(f"tags: {', '.join(self.tags) or '(none)'}")
        if self.mandates:
            lines.append("recurring payments: " + "; ".join(self.mandates))
        if self.requests:
            lines.append("open payment requests (number after #): " + "; ".join(self.requests))
        if self.pending is not None:
            lines.append(f"pending payments: {self.pending}")
        docs = ", ".join(f"{h} ({t} file)" if t.startswith(".") else f"{h} ({t})" for h, t in self.documents.items())
        lines.append(f"attached documents, web pages and pastes: {docs or '(none)'}")
        lines.append(f"TODAY: {now.date().isoformat()}")
        if self.sql_schema:
            lines.append("")
            lines.append("ENGINE SCHEMA (for insight):")
            lines.append(self.sql_schema)
        return "\n".join(lines)


@dataclass(frozen=True)
class PlannerResult:
    output: PllmOutput
    model: str
    backend: str


class Planner:
    def __init__(self, gateway):
        self.gateway = gateway
        self.schema = schemas.load(OUTPUT_SCHEMA)

    def system_prompt(self, ctx: PlannerContext) -> str:
        return f"{SYSTEM}\n\n{render()}\n\n{ctx.block()}\n\nFINAL SCOPE CHECK\n{FINAL_SCOPE_CHECK}"

    def plan(self, memory: list[BaseMessage], message: str, ctx: PlannerContext) -> PlannerResult:
        masker = CloudMasker(wallet_names=ctx.wallets, payee_names=[p["name"] for p in ctx.payees])
        msgs = [*memory, HumanMessage(message)]
        system = self.system_prompt(ctx)
        for attempt in range(2):
            result = self.gateway.invoke_json("pllm", system, msgs, self.schema, masker=masker)
            try:
                out = PllmOutput.model_validate(result.data)
            except ValidationError as exc:
                first = exc.errors(include_input=False, include_url=False)[0].get("msg", "invalid")
                raise PipelineError("E_PLAN_REJECTED", detail=first.removeprefix("Value error, ")) from None
            if not out.script:
                break
            out = out.model_copy(update={"script": unescape_script(out.script)})
            if needs_cap_question(out.script, memory, message):
                point("pllm", "Asked for a recurring cap the user never gave")
                out = PllmOutput(kind="chat", reply=CAP_QUESTION)
                break
            try:
                tree = check(out.script)
            except ScriptError as exc:
                detail = f"line {exc.line}: {exc.detail}" if exc.line else exc.detail
                if attempt:
                    raise PipelineError(exc.code, detail=detail) from None
                msgs = [*msgs, AIMessage(content=json.dumps(result.data)), HumanMessage(
                    content=f"The interpreter rejected your program ({detail}). Return the complete corrected JSON. "
                            "Preserve the user's requested recipients, assets and amounts.")]
            else:
                script = expand_shared_payment(out.script, tree, message)
                if script != out.script:
                    out = out.model_copy(update={"script": script})
                break
        return PlannerResult(out, result.model, result.backend)


CAP_QUESTION = ("What's the most a single payment may ever be? Give one cap per payee, "
                "at least the amount, or say same as the amount.")
_RECURRING = re.compile(r"\brecurring\s*\(")
# shortcut: a word list, not a parse of the cap; widen it if users phrase caps in ways it misses.
_CAP_WORDS = re.compile(r"\b(caps?|capped|at most|max|maximum|limit|up to|no more than|not more than|"
                        r"ceiling|same)\b", re.IGNORECASE)


def needs_cap_question(script: str, memory: list[BaseMessage], message: str) -> bool:
    """A recurring payment's cap must come from the user (pipeline D143). Models copy the amount
    into it, so code asks instead, unless the user named a cap or is answering this question."""
    if not _RECURRING.search(script):
        return False
    said = [message, *(m.content for m in memory if isinstance(m, HumanMessage))]
    if any(_CAP_WORDS.search(str(t)) for t in said):
        return False
    return not any(isinstance(m, AIMessage) and CAP_QUESTION in str(m.content) for m in memory)


def unescape_script(script: str) -> str:
    """Some models JSON-escape the script twice ("a\\nb", "\\\""). When the script doesn't parse
    as written but its one-level unescaped form does, use that. The result still goes through
    the interpreter's full check, so this only fixes formatting, never what is allowed."""
    import ast

    try:
        ast.parse(script)
        return script
    except SyntaxError:
        pass
    if "\\n" not in script and '\\"' not in script:
        return script
    try:
        candidate = json.loads(f'"{script}"')
        ast.parse(candidate)
    except (ValueError, SyntaxError):
        return script
    return candidate


def memory_reply(kind: str, text: str) -> AIMessage:
    """What the P-LLM remembers of its own turn: its reply, never program results."""
    return AIMessage(json.dumps({"kind": kind, "reply": text})[:2000])


__all__ = ["Planner", "PlannerContext", "PlannerResult", "PllmOutput", "memory_reply"]
