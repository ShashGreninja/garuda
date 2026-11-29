"""A script from an external agent (Claude Code, Codex, ...) instead of the P-LLM's (pipeline D71).

The user types their request into their agent; the agent writes the script and hands it, with
the user's own words, to the running wallet over MCP (pipeline/mcp, docs/AGENT-INBOX.md). The
wallet sends both to this child as an `agent` message (PIPELINE-STDIO section 3).

Everything after the planner is the same as a typed turn: the user's words go through
`session.ingest` (secret scan, pastes, web addresses, address masking), the script through the
interpreter's checks and its sandboxed child, then the release gate in its normal mode, grounding
names and amounts in those words and asking the one usual check for anything else. The P-LLM is
never called and its memory is not touched. The only mark of the agent is meta 101 and 102.
"""
from __future__ import annotations

import re

from ..core.errors import PipelineError
from ..core.security import secrets
from ..engine.context import load_context
from ..gate.release import Gate, GateInput, Released
from ..interpreter.runtime import check
from ..interpreter.values import ScriptError
from ..readers.document.prepare import for_job
from .session import Session

MODEL_LABEL = "mcp:external-agent"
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


def run_agent_script(session: Session, script: str, user_text: str) -> Released:
    """The agent's script with the user's words -> the gate's `Released`. Raises PipelineError."""
    session.released = None
    check_script(script)
    masked = session.ingest(user_text)
    if masked is None:
        raise PipelineError("E_PLAN_REJECTED", detail="the user's words are empty")
    script = _tokens_for_typed(session, script)
    ctx = load_context(session.engine, session.settings.default_payer, session.doc_types())
    job = {"script": script, "schemas": {},
           "documents": {h: for_job(d) for h, d in session.documents.items()},
           "unusable": dict(session.unusable),
           "default_payer": ctx.default_payer, "wallets": ctx.wallets}
    if session.config is not None:
        job["config"] = session.config
    session.ui.say("Running the script your agent wrote…")
    result = session.run_interpreter(job)
    if not result.get("ok"):
        err = result.get("error") or {}
        raise Stopped(str(err.get("code") or "E_INTERPRETER"), str(err.get("message") or "the script failed"))
    released = Gate(session.ui).release(GateInput(
        result=result, vault=session.vault, user_texts=session.user_texts,
        wallets=ctx.wallets, default_payer=ctx.default_payer, requested_at=session.requested_at,
        prompt=masked, script=script, model=MODEL_LABEL, sources=dict(session.sources),
        request_labels=ctx.requests or []))
    for request in _requests(released.requests):
        request["meta"]["102"] = ORIGIN
    session.released = released
    return released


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


__all__ = ["MODEL_LABEL", "ORIGIN", "check_script", "run_agent_script"]
