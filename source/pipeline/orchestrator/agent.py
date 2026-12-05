"""A script from an external agent (Claude Code, Codex, ...) instead of the P-LLM's (pipeline D75).

The user types their request into their agent; the agent writes the script and hands it, with
the user's own words, to the running wallet over MCP (pipeline/mcp, reference/AGENT-INBOX.md). The
wallet sends both to this child as an `agent` message (PIPELINE-STDIO section 3).

Everything after the planner is the same as a typed turn: the user's words go through
`ingest` (secret scan, address masking), the script through the interpreter's checks and its
sandboxed child, then the release gate in its normal mode, grounding names and amounts in those
words and asking the one usual check for anything else. The P-LLM is never called and its memory
is not touched. The only mark of the agent is meta 101 and 102.

Each plan runs in its own throwaway session (`_scratch`): a fresh vault, no earlier messages, no
documents, web pages or pastes. So the agent's words never ground a later typed message, an
address it sent never becomes a token the user's next message can use, and its script can't read
a file the user attached in the wallet. Only the gate's result is copied back for the reply.

Refused before anything is sent:
- a web address in the user's words (nothing is fetched for an agent);
- a script with an `if` (a condition's branch would show in the codes the agent gets back);
- an `insight` request (its SQL can be written to succeed or fail on the user's data).
"""
from __future__ import annotations

import dataclasses
import re

from ..core import telemetry
from ..core.errors import PipelineError
from ..core.security import secrets
from ..core.security.vault import Vault
from ..catalog.spec import AGENT_INTENTS
from ..engine.context import load_context
from ..gate.release import Gate, GateInput, Released
from ..interpreter.runtime import check
from ..interpreter.values import ScriptError
from ..readers.web.urls import find_urls
from .session import Session

MODEL_LABEL = "mcp:external-agent"
# The name of the agent the user allowed in the wallet (policy engine D158), as the wallet sends it.
AGENT_NAME = re.compile(r"[a-z0-9._-]{1,32}")
ORIGIN = "agent"
MAX_SCRIPT = 8000
ADDRESS = re.compile(r"0[xX][0-9a-fA-F]{40}(?![0-9a-fA-F])")


class Stopped(PipelineError):
    """The interpreter child's own error, passed on with its code and already-written message."""

    def __init__(self, code: str, message: str):
        self._text = message[:300]
        super().__init__("E_INTERPRETER", detail=self._text)
        self.code = code if code.startswith("E_") and len(code) <= 40 else "E_INTERPRETER"

    @property
    def message(self) -> str:
        return self._text


def check_script(script: object) -> str:
    """The script's language check, before anything runs. Raises PipelineError."""
    if not isinstance(script, str) or not script.strip():
        raise PipelineError("E_SCRIPT_REJECTED", detail="the script is empty")
    if len(script) > MAX_SCRIPT:
        raise PipelineError("E_SCRIPT_REJECTED", detail=f"the script is longer than {MAX_SCRIPT} characters")
    finding = secrets.scan(script)
    if finding is not None:
        raise PipelineError("E_SENSITIVE_INPUT", kind=finding.kind, hint=secrets.hint(script))
    try:
        check(script)
    except ScriptError as exc:
        raise PipelineError("E_SCRIPT_REJECTED", detail=f"line {exc.line}: {exc.detail}"[:300]) from None
    return script


def run_agent_script(session: Session, script: str, user_text: str, agent_name: str | None = None) -> Released:
    """The agent's script with the user's words -> the gate's `Released`. Raises PipelineError.

    `session` is the wallet's session; the plan runs in a throwaway copy of it (`_scratch`) and
    only `released` is set on the real one. `agent_name`: the agent the user allowed in the
    wallet; meta 101 becomes `mcp:<name>` (D77)."""
    model = f"mcp:{agent_name}" if agent_name and AGENT_NAME.fullmatch(agent_name) else MODEL_LABEL
    session.released = None
    check_script(script)
    if find_urls(user_text):
        raise PipelineError("E_PLAN_REJECTED", detail="web addresses aren't available to agents; "
                                                      "nothing was fetched")
    run = _scratch(session)
    masked = run.ingest(user_text)
    if masked is None:
        raise PipelineError("E_PLAN_REJECTED", detail="the user's words are empty")
    script = _tokens_for_typed(run, script)
    ctx = load_context(run.engine, run.settings.default_payer, {})
    job = {"script": script, "schemas": {}, "documents": {}, "unusable": {},
           "default_payer": ctx.default_payer, "wallets": ctx.wallets}
    if run.config is not None:
        job["config"] = run.config
    run.ui.say("Running the script your agent wrote…")
    result = run.run_interpreter(job)
    if not result.get("ok"):
        err = result.get("error") or {}
        raise Stopped(str(err.get("code") or "E_INTERPRETER"), str(err.get("message") or "the script failed"))
    _refuse_for_agents(result)
    with telemetry.span("pipeline.release", **{"turn.source": "agent"}) as sp:
        try:
            released = Gate(run.ui).release(GateInput(
                result=result, vault=run.vault, user_texts=run.user_texts,
                wallets=ctx.wallets, default_payer=ctx.default_payer, requested_at=run.requested_at,
                prompt=masked, script=script, model=model, sources={},
                request_labels=ctx.requests or [],
                # One question for the whole plan, every value on it (D131): the agent wrote the
                # plan and the words it was checked against.
                confirm_all=(f"Your agent {agent_name or 'an external agent'} asks for this. Nothing here was "
                             "typed in this wallet; check every value:")))
        except PipelineError as exc:
            telemetry.count("ef_pipeline_gate_total", outcome=exc.code)
            raise
        sp.set("gate.mode", released.mode).set("requests", len(released.requests))
        telemetry.count("ef_pipeline_gate_total", outcome="ok")
    for request in _requests(released.requests):
        request["meta"]["102"] = ORIGIN
    session.released = released
    return released


def _scratch(session: Session) -> Session:
    """A copy of the wallet's session for one agent plan: the same UI, engine relay, interpreter
    and settings, but nothing the user said, typed, attached or opened, and nothing kept after."""
    return dataclasses.replace(
        session, vault=Vault(), documents={}, unusable={}, urls={}, sources={}, user_texts=[],
        requested_at=0, context=None, released=None, notes=[], _pastes=0)


def _refuse_for_agents(result: dict) -> None:
    """What an agent may not run, checked on the interpreter's result before the gate asks the
    user anything. A condition picks a branch on the user's data, and the codes the agent gets
    back would show which branch ran; an `insight` query can be written to fail on that data."""
    if result.get("conds") or any(r.get("path") for r in result.get("requests") or []):
        raise PipelineError("E_PLAN_REJECTED", detail="conditions (if) aren't available to agents; "
                                                      "ask in the wallet instead")
    if any(r.get("intent") == "insight" for r in result.get("requests") or []):
        raise PipelineError("E_PLAN_REJECTED", detail="questions answered with SQL (insight) aren't "
                                                      "available to agents; ask in the wallet instead")
    # Least privilege (D130, Meta's Rule of Two): an agent pays, asks, schedules and reads; what
    # changes the rules or the wallet is asked for in the wallet itself.
    if barred := sorted({r.get("intent") for r in result.get("requests") or []} - set(AGENT_INTENTS)):
        raise PipelineError("E_PLAN_REJECTED", detail=f"{', '.join(barred)} isn't available to agents; "
                                                      "change it in the wallet instead")


def _tokens_for_typed(session: Session, script: str) -> str:
    """An address the user typed becomes its <ADDR_n> in the script. Any other address is left
    as written: never added to the vault (that would make it look typed), so the gate refuses
    the raw 0x like any address the user didn't type."""
    def swap(m: re.Match) -> str:
        return session.vault.token_of(m.group(0)) or m.group(0)
    return ADDRESS.sub(swap, script)


def _requests(items: list) -> list[dict]:
    """Every request in a released list, inside `if` branches too."""
    out = []
    for item in items:
        if not isinstance(item, dict):
            continue
        if isinstance(item.get("meta"), dict):
            out.append(item)
        for branch in ("then", "else"):
            if isinstance(item.get(branch), list):
                out.extend(_requests(item[branch]))
    return out


__all__ = ["AGENT_NAME", "MODEL_LABEL", "ORIGIN", "check_script", "run_agent_script"]
