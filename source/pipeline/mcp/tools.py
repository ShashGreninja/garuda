"""What the MCP tools do (pipeline D75).

The user types their request into their agent (Claude Code, Codex, Antigravity, ...). The agent
takes the P-LLM's place: it reads the language and catalog (`wallet_context`), writes a script,
and hands it with the user's own words to the user's running wallet (`submit_script`). The wallet
gives both to its pipeline child, which runs the script on the interpreter and checks it with the
release gate exactly as for a typed message; the engine then applies the caps and Cedar policy
and shows its approval card. The agent gets back the outcome and per-intent codes only.

Nothing here reaches the policy engine: the wallet is its only client.
"""
from __future__ import annotations

import hashlib
import json
import os
import secrets as _secrets
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass, field

from ..catalog.spec import AGENT_INTENTS, render
from ..core.errors import PipelineError
from ..core.paths import PIPELINE_DIR
from ..core.security import secrets
from ..orchestrator.agent import check_script
from ..pllm.planner import PlannerContext
from . import inbox, launch

MAX_USER_TEXT = 4000
# How long a tool call waits for the user before it answers `pending` with a ticket: under the
# 60 s many MCP clients allow a tool call (pipeline D78).
WAIT = 45.0
# A finished plan with the same script and words within this window isn't sent again unless the
# agent says the user wants it again (`new_request`).
REPEAT_WINDOW = 600.0
MAX_JOBS = 50
# Outcomes after which an identical plan is a repeat; `busy` and `error` ran nothing, so a retry is fine.
FINAL = ("sent", "partial", "denied", "cancelled")
NOTE = "the wallet checks names against the user's saved payees when the script runs"


def _language_rules() -> str:
    """The program language and rules from the P-LLM's prompt (one source of truth), without its examples."""
    text = (PIPELINE_DIR / "pllm" / "prompts" / "system.txt").read_text(encoding="utf-8")
    start, end = text.find("PROGRAM LANGUAGE"), text.find("EXAMPLES")
    return text[start:end].strip() if start != -1 and end > start else ""


HOW_TO = """HOW TO USE THIS SERVER
- You plan wallet actions on TEST networks by writing a short program (a "script") in the language
  below. You take the place of the wallet's own planner.
- Call submit_script with the script AND the user's request copied word for word into user_text.
  Never rewrite or add to the user's words. submit_script runs check_script's checks first and
  returns the same error, so check_script is only for testing a script without sending it.
- This context stays valid for the rest of the chat: read it once, not before every request.
- The wallet checks the script against user_text like a typed message: every name, amount and
  address in the script should appear in user_text; anything else the user is asked about.
  Write addresses exactly as the user typed them (0x...); they are masked for you.
- The user approves every payment on the wallet's own card with their password. You get back
  only the outcome (sent, partial, denied, cancelled, busy or error) and a code per request.
- If submit_script answers "pending", the user is still deciding: call get_result with its ticket
  (again if it says pending). Never submit the same plan again while one is pending. The same
  plan again soon after it ran answers "repeat" and sends nothing: only if the user asked for it
  again, submit it with new_request=true.
- Where the rules below mention "reply", "kind", "script" and "schemas" as JSON output, use the
  tool arguments instead: just the script. Documents and web pages are not available here.
- Not available to you, so the wallet refuses them: web addresses in user_text, conditions
  (if), and insight (SQL) questions. Ask the user to type those in the wallet instead."""


def _wallets_from_env() -> list[str]:
    raw = os.environ.get("PIPELINE_MCP_WALLETS", "")
    return [w.strip().lower() for w in raw.split(",") if w.strip()][:20]


def _float_env(name: str, default: float) -> float:
    try:
        return float(os.environ.get(name, str(default)))
    except ValueError:
        return default


def _timeout_from_env() -> float:
    return _float_env("PIPELINE_AGENT_TIMEOUT", 600.0)


@dataclass
class _Job:
    """One plan handed to the wallet: answered on a background thread while tool calls wait on it."""
    ticket: str
    fingerprint: str
    done: threading.Event = field(default_factory=threading.Event)
    result: dict | None = None
    finished: float | None = None


@dataclass
class Harness:
    """The MCP tools. `submit(script, user_text, agent)` is the wallet's agent socket; tests pass
    an in-process one. `name` and `key` are this server's identity on the socket (D158): the name
    the agent gives in `initialize` (or `PIPELINE_AGENT_NAME`), and a key made when the process
    starts, never shown to the agent."""
    wallets: list[str]
    default_payer: str | None
    submit: Callable[[str, str, dict], dict] | None = None
    name: str = "unnamed"
    key: str = field(default_factory=inbox.new_key, repr=False)
    name_fixed: bool = False                     # PIPELINE_AGENT_NAME set: initialize doesn't rename
    wait: float = WAIT                           # how long a tool call waits before `pending`
    # Opens the wallet in its own terminal window when none is listening (launch.py, D128).
    ensure_wallet: Callable[[], object] | None = None
    _jobs: dict[str, _Job] = field(default_factory=dict, repr=False)
    _lock: threading.Lock = field(default_factory=threading.Lock, repr=False)

    @classmethod
    def from_env(cls) -> Harness:
        wallets = _wallets_from_env()
        default = os.environ.get("PIPELINE_DEFAULT_PAYER") or (wallets[0] if len(wallets) == 1 else None)
        timeout = _timeout_from_env()
        env_name = os.environ.get("PIPELINE_AGENT_NAME", "").strip()
        return cls(wallets=wallets, default_payer=default, name=inbox.clean_name(env_name or "unnamed"),
                   name_fixed=bool(env_name), wait=_float_env("PIPELINE_AGENT_WAIT", WAIT),
                   submit=lambda script, user_text, agent: inbox.submit(script, user_text, timeout, agent=agent),
                   ensure_wallet=launch.ensure_wallet if launch.autostart_enabled() else None)

    def set_client_name(self, raw: object) -> None:
        """The agent's name from `initialize` (`clientInfo.name`), unless the environment set one."""
        if not self.name_fixed:
            self.name = inbox.clean_name(raw)

    def wallet_context(self) -> str:
        if self.ensure_wallet is not None:          # open the window while the agent writes the script
            threading.Thread(target=self._warm_up, daemon=True).start()
        ctx = PlannerContext(wallets=list(self.wallets), default_payer=self.default_payer, engine_note=NOTE)
        # Only what an agent may ask for (D130): it isn't told about intents the wallet refuses it.
        return "\n\n".join([HOW_TO, _language_rules(), render(only=AGENT_INTENTS), ctx.block()])

    def check_script(self, script: object) -> dict:
        try:
            check_script(script)
        except PipelineError as exc:
            return _error(exc.code, exc.message)
        return {"ok": True, "message": "the script is in the allowed language; submit it with submit_script"}

    def submit_script(self, script: object, user_text: object, new_request: object = False) -> dict:
        """Hand the script and the user's words to the wallet. Waits up to `wait` seconds for the
        outcome, then answers `pending` with a ticket for `get_result` (D78). The same plan while
        one is pending gets that plan's ticket; the same plan again within `REPEAT_WINDOW` of
        finishing answers its first result, marked `repeat`, unless `new_request` is true."""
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
        fingerprint = hashlib.sha256(f"{script}\0{user_text}".encode()).hexdigest()
        now = time.monotonic()
        with self._lock:
            self._prune(now)
            same = [j for j in self._jobs.values() if j.fingerprint == fingerprint]
            pending = next((j for j in same if not j.done.is_set()), None)
            recent = next((j for j in sorted(same, key=lambda j: j.finished or 0, reverse=True)
                           if j.done.is_set() and j.result and j.result.get("outcome") in FINAL), None)
            if pending is not None:
                job = pending
            elif recent is not None and new_request is not True:
                out = {**(recent.result or {}), "repeat": True,
                       "message": f"This exact request already ran (outcome: {recent.result['outcome']}), so "
                                  "nothing was sent again. If the user asked for it again, call submit_script "
                                  "with new_request=true."}
                return out
            else:
                job = _Job(ticket=_secrets.token_hex(8), fingerprint=fingerprint)
                self._jobs[job.ticket] = job
                threading.Thread(target=self._run, args=(job, script, user_text), daemon=True).start()
        return self._answer(job)

    def get_result(self, ticket: object) -> dict:
        """The outcome of a plan `submit_script` answered `pending` for; waits up to `wait` seconds."""
        with self._lock:
            job = self._jobs.get(ticket) if isinstance(ticket, str) else None
        if job is None:
            return _error("E_UNKNOWN_TICKET", "no plan has that ticket (tickets last about ten minutes after "
                                              "the plan ends)")
        return self._answer(job)

    def _answer(self, job: _Job) -> dict:
        if job.done.wait(self.wait) and job.result is not None:
            return {**job.result, "ticket": job.ticket} if job.result.get("ok") else job.result
        return {"ok": True, "sent": False, "outcome": "pending", "ticket": job.ticket,
                "message": "The user is still deciding in the wallet. Call get_result with this ticket; "
                           "don't submit the plan again."}

    def _warm_up(self) -> None:
        try:
            self.ensure_wallet()  # type: ignore[misc]
        except Exception:  # noqa: BLE001 - submit_script reports a failed launch
            pass

    def _run(self, job: _Job, script: str, user_text: str) -> None:
        try:
            if self.ensure_wallet is not None:
                self.ensure_wallet()
            got = self.submit(script, user_text, {"name": self.name, "key": self.key})  # type: ignore[misc]
            out = {"ok": True, "sent": got["outcome"] == "sent", "outcome": got["outcome"],
                   "results": got["results"]}
            if got.get("message"):
                out["message"] = got["message"]
        except (inbox.InboxError, launch.LaunchError) as exc:
            out = _error("E_WALLET_UNAVAILABLE", exc.message)
        except Exception:  # noqa: BLE001 - a bug must not leave the agent waiting forever
            out = _error("E_INTERNAL", "the wallet's answer couldn't be read")
        job.result, job.finished = out, time.monotonic()
        job.done.set()

    def _prune(self, now: float) -> None:
        """Forget finished plans older than `REPEAT_WINDOW`, and the oldest beyond `MAX_JOBS`."""
        for ticket, j in list(self._jobs.items()):
            if j.done.is_set() and j.finished is not None and now - j.finished > REPEAT_WINDOW:
                del self._jobs[ticket]
        finished = sorted((j for j in self._jobs.values() if j.done.is_set()), key=lambda j: j.finished or 0)
        for j in finished[: max(0, len(self._jobs) - MAX_JOBS)]:
            del self._jobs[j.ticket]


def _error(code: str, message: str) -> dict:
    return {"ok": False, "error": {"code": code, "message": message}}


def as_text(result: object) -> str:
    return result if isinstance(result, str) else json.dumps(result, indent=2, ensure_ascii=False)


__all__ = ["Harness", "as_text"]
