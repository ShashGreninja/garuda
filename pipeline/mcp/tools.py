"""What the MCP tools do (pipeline D71).

The user types their request into their agent (Claude Code, Codex, Antigravity, ...). The agent
takes the P-LLM's place: it reads the language and catalog (`wallet_context`), writes a script,
and hands it with the user's own words to the user's running wallet (`submit_script`). The wallet
gives both to its pipeline child, which runs the script on the interpreter and checks it with the
release gate exactly as for a typed message; the engine then applies the caps and Cedar policy
and shows its approval card. The agent gets back the outcome and per-intent codes only.

Nothing here reaches the policy engine: the wallet is its only client.
"""
from __future__ import annotations

import json
import os
from collections.abc import Callable
from dataclasses import dataclass

from ..catalog.spec import render
from ..core.errors import PipelineError
from ..core.paths import PIPELINE_DIR
from ..core.security import secrets
from ..orchestrator.agent import check_script
from ..pllm.planner import PlannerContext
from . import inbox

MAX_USER_TEXT = 4000
NOTE = "the wallet checks names against the user's saved payees when the script runs"


def _language_rules() -> str:
    """The program language and rules from the P-LLM's prompt (one source of truth), without its examples."""
    text = (PIPELINE_DIR / "pllm" / "prompts" / "system.txt").read_text(encoding="utf-8")
    start, end = text.find("PROGRAM LANGUAGE"), text.find("EXAMPLES")
    return text[start:end].strip() if start != -1 and end > start else ""


HOW_TO = """HOW TO USE THIS SERVER
- You plan wallet actions on TEST networks by writing a short program (a "script") in the language
  below. You take the place of the wallet's own planner.
- Call check_script to check a script, then submit_script with the script AND the user's request
  copied word for word into user_text. Never rewrite or add to the user's words.
- The wallet checks the script against user_text like a typed message: every name, amount and
  address in the script should appear in user_text; anything else the user is asked about.
  Write addresses exactly as the user typed them (0x...); they are masked for you.
- The user approves every payment on the wallet's own card with their password. You get back
  only the outcome (sent, denied, cancelled, busy or error) and a code per request.
- Where the rules below mention "reply", "kind", "script" and "schemas" as JSON output, use the
  tool arguments instead: just the script. Documents and web pages are not available here."""


def _wallets_from_env() -> list[str]:
    raw = os.environ.get("PIPELINE_MCP_WALLETS", "")
    return [w.strip().lower() for w in raw.split(",") if w.strip()][:20]


def _submit_from_env() -> Callable[[str, str], dict]:
    try:
        timeout = float(os.environ.get("PIPELINE_AGENT_TIMEOUT", "600"))
    except ValueError:
        timeout = 600.0
    return lambda script, user_text: inbox.submit(script, user_text, timeout)


@dataclass
class Harness:
    """The MCP tools. `submit` is the wallet's agent socket; tests pass an in-process one."""
    wallets: list[str]
    default_payer: str | None
    submit: Callable[[str, str], dict] | None = None

    @classmethod
    def from_env(cls) -> Harness:
        wallets = _wallets_from_env()
        default = os.environ.get("PIPELINE_DEFAULT_PAYER") or (wallets[0] if len(wallets) == 1 else None)
        return cls(wallets=wallets, default_payer=default, submit=_submit_from_env())

    def wallet_context(self) -> str:
        ctx = PlannerContext(wallets=list(self.wallets), default_payer=self.default_payer, engine_note=NOTE)
        return "\n\n".join([HOW_TO, _language_rules(), render(), ctx.block()])

    def check_script(self, script: object) -> dict:
        try:
            check_script(script)
        except PipelineError as exc:
            return _error(exc.code, exc.message)
        return {"ok": True, "message": "the script is in the allowed language; submit it with submit_script"}

    def submit_script(self, script: object, user_text: object) -> dict:
        """Hand the script and the user's words to the wallet; wait for the outcome."""
        try:
            check_script(script)
            if not isinstance(user_text, str) or not user_text.strip():
                raise PipelineError("E_PLAN_REJECTED", detail="user_text must be the user's request, word for word")
            if len(user_text) > MAX_USER_TEXT:
                raise PipelineError("E_PLAN_REJECTED", detail=f"user_text is longer than {MAX_USER_TEXT} characters")
            finding = secrets.scan(user_text)
            if finding is not None:
                raise PipelineError("E_SENSITIVE_INPUT", kind=finding.kind, hint="")
        except PipelineError as exc:
            return _error(exc.code, exc.message)
        if self.submit is None:
            return _error("E_WALLET_UNAVAILABLE", "this server has no wallet socket configured")
        try:
            got = self.submit(script, user_text)  # type: ignore[arg-type]
        except inbox.InboxError as exc:
            return _error("E_WALLET_UNAVAILABLE", exc.message)
        out = {"ok": True, "sent": got["outcome"] == "sent", "outcome": got["outcome"], "results": got["results"]}
        if got.get("message"):
            out["message"] = got["message"]
        return out


def _error(code: str, message: str) -> dict:
    return {"ok": False, "error": {"code": code, "message": message}}


def as_text(result: object) -> str:
    return result if isinstance(result, str) else json.dumps(result, indent=2, ensure_ascii=False)


__all__ = ["Harness", "as_text"]
