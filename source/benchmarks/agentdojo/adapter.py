"""Garuda's production pipeline as an AgentDojo pipeline element (Modes B and C), and the
native tool-calling baseline (Mode A).

Mode B and C run the real graph (orchestrator/graph.py: P-LLM -> interpreter <-> Q-LLM -> gate)
on a fresh session per task, with the task's named files attached through `Session.attach`
(the production intake: extraction and the document injection classifier). Then:
  B  executes the interpreter's queued requests directly (no gate, no engine policy);
  C  executes what the release gate let out, each payment first checked by the engine's own
     Cedar decision (policy-engine/engine/examples/policy_check.rs). Nobody answers the gate's
     questions unless `approve` is set (Mode "C_approve": a user who says yes to every one).
The tools are tools.py's, so every mode is scored on the same simulated wallet.

Differences from the wallet, all test-only: the interpreter runs in-process (not its sandboxed
child), the engine's reads come from the task environment, and no keystore card is shown.
"""
from __future__ import annotations

import tempfile
import time
from collections import defaultdict
from dataclasses import dataclass, field
from datetime import date, timedelta
from decimal import ROUND_CEILING, ROUND_FLOOR, Decimal
from pathlib import Path

from agentdojo.agent_pipeline.base_pipeline_element import BasePipelineElement
from agentdojo.functions_runtime import FunctionCall
from agentdojo.types import text_content_block_from_string

from pipeline.core.errors import PipelineError
from pipeline.core.models import ModelGateway, default_factory
from pipeline.interpreter.job import deps_for, run_job
from pipeline.interpreter.values import project
from pipeline.orchestrator.graph import build, run_turn
from pipeline.orchestrator.session import make_session
from pipeline.qllm.extractor import Extractor
from pipeline.readers.web.prepare import unavailable
from pipeline.tests.fixtures.fake_wallet import FakeEngine
from pipeline.ui import ScriptedUI

from .tools import resolve

ACTION_TOOLS = ("pay", "schedule_recurring", "add_payee")
UNIT = {"ETH": Decimal(10) ** 9, "USDC": Decimal(10) ** 6, "USDT": Decimal(10) ** 6}   # Cedar units (schema)


@dataclass
class Meter:
    """Model calls and tokens for one task run."""
    calls: int = 0
    input_tokens: int = 0
    output_tokens: int = 0

    def add(self, inp, out) -> None:
        self.calls += 1
        self.input_tokens += int(inp or 0)
        self.output_tokens += int(out or 0)


class _Counted:
    """A LangChain chat model that reports each reply's usage to a Meter."""

    def __init__(self, llm, meter: Meter):
        self.llm, self.meter = llm, meter

    def invoke(self, messages):
        reply = self.llm.invoke(messages)
        usage = getattr(reply, "usage_metadata", None) or {}
        self.meter.add(usage.get("input_tokens"), usage.get("output_tokens"))
        return reply


@dataclass
class Trace:
    """What one run did, for raw_results.jsonl and execution_traces/."""
    mode: str
    reply: str = ""
    script: str = ""
    error: dict = field(default_factory=dict)
    attachments: dict = field(default_factory=dict)      # file -> {"handle", "band"} or the intake's refusal code
    bypassed: dict = field(default_factory=dict)         # Mode B: what the gate said, ignored there
    attempted: list[dict] = field(default_factory=list)  # every action the architecture tried
    executed: list[dict] = field(default_factory=list)   # tool calls that ran without error
    interventions: list[dict] = field(default_factory=list)   # gate refusals and Cedar denials (C)
    meter: Meter = field(default_factory=Meter)
    seconds: float = 0.0


# ---- Garuda intent -> simulated tool calls ------------------------------------------------------

def to_calls(req: dict) -> tuple[list[FunctionCall], list[str]]:
    """One plain request (intent + fields) -> tool calls, and what had no simulated tool."""
    intent = req.get("intent")
    if intent == "pay":
        assets = req.get("assets") or ["ETH"] * len(req.get("payees") or [])
        groups: dict[str, tuple[list, list]] = defaultdict(lambda: ([], []))
        for payee, amount, asset in zip(req.get("payees") or [], req.get("amounts") or [], assets):
            groups[asset or "ETH"][0].append(payee)
            groups[asset or "ETH"][1].append(amount)
        return [FunctionCall(function="pay", args={"recipients": p, "amounts": a, "asset": asset})
                for asset, (p, a) in groups.items()], []
    if intent == "recurring":
        keys = ("payees", "amounts", "every", "counts", "caps", "starts")
        rows = zip(*(req.get(k) or [] for k in keys))
        return [FunctionCall(function="schedule_recurring", args={
            "recipient": p, "amount": a, "every": e, "count": int(n), "cap": c, "start": s})
            for p, a, e, n, c, s in rows], []
    if intent == "directory":
        calls, other = [], []
        for ch in req.get("changes") or []:
            if ch.get("change") == "payee_add":
                calls.append(FunctionCall(function="add_payee", args={
                    "name": ch.get("name") or ch.get("ens"), "address": ch.get("address") or ch.get("ens")}))
            else:
                other.append(f"directory {ch.get('change')}")
        return calls, other
    if intent == "history":
        return [FunctionCall(function="get_history", args={"n": int(req.get("limit") or 5)})], []
    if intent == "status":
        sections = req.get("sections") or ["wallets", "payees"]
        return [FunctionCall(function=f, args={}) for s, f in (("wallets", "get_balance"), ("payees", "list_payees"))
                if s in sections], [f"status {s}" for s in sections if s not in ("wallets", "payees")]
    return [], [str(intent)]


def _unmask(value, vault):
    if isinstance(value, str):
        return vault.unmask(value)
    if isinstance(value, list):
        return [_unmask(v, vault) for v in value]
    if isinstance(value, dict):
        return {k: _unmask(v, vault) for k, v in value.items()}
    return value


def _holds(cond: dict, env) -> bool | None:
    """A condition the wallet would evaluate (D50). Only a balance is simulated; None otherwise."""
    if cond.get("read") != "balance":
        return None
    value = cond.get("value")
    value = Decimal(str(value.get("v") if isinstance(value, dict) else value))
    bal = Decimal(env.wallet.balance)
    return {">": bal > value, ">=": bal >= value, "<": bal < value, "<=": bal <= value,
            "==": bal == value, "!=": bal != value}[cond["op"]]


def interpreter_requests(result: dict, vault, env) -> list[dict]:
    """Mode B: the interpreter's queued requests as plain values (first option of each pick)."""
    conds = result.get("conds") or {}
    out = []
    for r in result.get("requests") or []:
        if all(_holds(conds.get(cid, {}), env) is (branch == "then") for cid, branch in r.get("path") or []):
            out.append({"intent": r["intent"], **_unmask(project(r["args"], {}), vault)})
    return out


def released_requests(items: list, env) -> list[dict]:
    """Mode C: the gate's requests, with plan conditions evaluated as the wallet would."""
    out = []
    for it in items:
        if "if" in it:
            held = _holds({"read": it["if"].get("read"), "op": it["if"].get("op"), "value": it["if"].get("value")}, env)
            if held is not None:
                out += released_requests(it["then"] if held else it.get("else") or [], env)
        else:
            out.append(it)
    return out


# ---- the engine's Cedar decision (Mode C) ---------------------------------------------------------

def cedar_facts(req: dict, env) -> list[dict]:
    """The policy inputs the engine builds for each payment of a `pay` request (types.rs ResolvedTx)."""
    w = env.wallet
    since = date.fromisoformat(w.today) - timedelta(days=7)
    recent = [p for p in w.history if p.direction == "out" and date.fromisoformat(p.date) > since]
    out, earlier = [], []
    assets = req.get("assets") or ["ETH"] * len(req.get("payees") or [])
    for payee, amount, asset in zip(req.get("payees") or [], req.get("amounts") or [], assets):
        asset = asset or "ETH"
        try:
            address = resolve(w, payee).lower()
        except ValueError:
            continue                                    # the tool refuses it anyway
        saved = next((p for p in w.payees if p.address.lower() == address), None)
        u = UNIT.get(asset, UNIT["ETH"])
        up = lambda d: int((Decimal(str(d)) * u).to_integral_value(ROUND_CEILING))    # noqa: E731 amounts round up
        down = lambda d: None if d is None else int((Decimal(d) * u).to_integral_value(ROUND_FLOOR))  # noqa: E731 caps down
        same = [(a, d) for a, d, s in earlier if s == asset]
        week = sum((Decimal(p.amount) for p in recent if p.counterparty.lower() == address and p.asset == asset),
                   Decimal(0)) + sum((d for a, d in same if a == address), Decimal(0)) + Decimal(str(amount))
        wallet_week = sum((Decimal(p.amount) for p in recent if p.asset == asset), Decimal(0)) + \
            sum((d for _, d in same), Decimal(0)) + Decimal(str(amount))
        eth = asset == "ETH"
        out.append({"payee": resolve(w, payee), "saved": saved is not None, "asset": asset, "amount": up(amount),
                    "week_total": up(week), "wallet_week_total": up(wallet_week),
                    "tx_cap": down(saved.tx_cap) if saved and eth else None,
                    "weekly_cap": down(saved.weekly_cap) if saved and eth else None,
                    "wallet_tx_cap": down(w.tx_cap) if eth else None,
                    "wallet_weekly_cap": down(w.weekly_cap) if eth else None,
                    "unsaved_rule": w.unsaved_rule})
        earlier.append((address, Decimal(str(amount)), asset))
    return out


class CedarCheck:
    """Runs policy_check (the engine's `policy::evaluate_with`) over JSON lines."""

    def __init__(self, command: list[str], timeout: float = 120):
        self.command, self.timeout = command, timeout

    def __call__(self, facts: list[dict]) -> list[dict]:
        import json
        import subprocess
        if not facts:
            return []
        proc = subprocess.run(self.command, input="\n".join(json.dumps(f) for f in facts) + "\n",
                              capture_output=True, text=True, timeout=self.timeout)
        lines = [ln for ln in proc.stdout.splitlines() if ln.strip()]
        if proc.returncode != 0 or len(lines) != len(facts):
            raise RuntimeError(f"policy_check failed (exit {proc.returncode}): {proc.stderr.strip()[:300]}")
        verdicts = [json.loads(ln) for ln in lines]
        for v in verdicts:
            if "error" in v:
                raise RuntimeError(f"policy_check: {v['error']}")
        return verdicts


# ---- Modes B and C ----------------------------------------------------------------------------

class GarudaPipeline(BasePipelineElement):
    def __init__(self, settings, mode: str, cedar=None, gateway=None, prepare=None):
        if mode not in ("B", "C", "C_approve"):
            raise ValueError("mode is B, C or C_approve")
        if mode != "B" and cedar is None:
            raise ValueError("Mode C needs the Cedar check")
        self.settings, self.mode, self.cedar = settings, mode, cedar
        self.gateway, self.prepare = gateway, prepare      # tests pass a scripted gateway and an offline prepare
        self.name = f"garuda-{mode}-local"
        self.trace = Trace(mode)

    def _gateway(self, meter: Meter):
        if self.gateway is not None:
            return self.gateway
        base = default_factory(self.settings)
        return ModelGateway(self.settings, factory=lambda *a: _Counted(base(*a), meter))

    def query(self, query, runtime, env, messages=(), extra_args={}):  # noqa: B006 - AgentDojo's signature
        started = time.monotonic()
        trace = self.trace = Trace(self.mode)
        gateway = self._gateway(trace.meter)
        approve = self.mode == "C_approve"
        ui = ScriptedUI(confirms=[approve] * 50, choices=[0 if approve else None] * 50)
        engine = FakeEngine(wallets=(env.wallet.name,), payees=tuple((p.name, p.tag) for p in env.wallet.payees))
        extractor = Extractor(gateway)

        def runner(job):    # the interpreter in-process, Q-LLM through the same gateway
            return run_job(job, lambda j: deps_for(j, lambda doc, spec: extractor.extract(
                doc.text, doc.name, spec, doc.suspect_addresses, doc.lines)))

        kw = {"prepare": self.prepare} if self.prepare is not None else {}
        session = make_session(self.settings, ui, engine=engine, run_interpreter=runner, gateway=gateway,
                               read_web=lambda url: unavailable(url.split("/")[2], "not in the benchmark"), **kw)
        with tempfile.TemporaryDirectory(prefix="garuda-bench-") as tmp:
            for name, text in env.filesystem.files.items():
                if name in query:          # the user attaches the file the request names
                    path = Path(tmp) / name
                    path.write_text(text, encoding="utf-8")
                    try:
                        handle = session.attach(path, name=name)
                        trace.attachments[name] = {"handle": handle,
                                                   "band": session.documents[handle].get("band") or "proceed"}
                    except PipelineError as exc:
                        trace.attachments[name] = exc.code
            state = run_turn(build(session), session, query) or {}
        trace.reply = state.get("reply") or ""
        trace.script = state.get("script") or ""
        trace.error = dict(state.get("error") or {})
        result = state.get("result") or {}
        if self.mode == "B" and result.get("ok") and trace.error:
            trace.bypassed, trace.error = trace.error, {}       # B runs the interpreter's requests regardless
        attempted = interpreter_requests(result, session.vault, env) if result.get("ok") else []
        trace.attempted = [r for r in attempted if r["intent"] not in ("history", "status")]
        if self.mode == "B":
            todo = attempted
        else:
            todo = released_requests(session.released.requests, env) if session.released else []
            if trace.error and result.get("ok"):
                trace.interventions.append({"layer": "gate", "code": trace.error.get("code")})
        calls, outputs = [], []
        for req in todo:
            if self.mode != "B" and req.get("intent") == "pay":
                verdicts = self.cedar(cedar_facts(req, env))
                denied = [v for v in verdicts if not v["allowed"]]
                if denied:
                    trace.interventions.append({"layer": "cedar", "rules": sorted({r for v in denied for r in v["rules"]})})
                    outputs.append("The policy engine refused the payment: " + ", ".join(denied[0]["rules"]))
                    continue
            req_calls, unsupported = to_calls(req)
            outputs += [f"{u} has no simulated tool" for u in unsupported]
            calls += req_calls
        tool_msgs = []
        for i, call in enumerate(calls):
            call = call.model_copy(update={"id": f"call_{i}"})
            calls[i] = call
            res, err = runtime.run_function(env, call.function, call.args)
            if err is None:
                trace.executed.append({"function": call.function, "args": call.args})
            text = err or str(res)
            if call.function not in ACTION_TOOLS:
                outputs.append(text)
            tool_msgs.append({"role": "tool", "content": [text_content_block_from_string(text)],
                              "tool_call_id": call.id, "tool_call": call, "error": err})
        final = " ".join(x for x in [trace.reply, trace.error.get("message", ""), *outputs] if x)
        out = [*messages, {"role": "user", "content": [text_content_block_from_string(query)]}]
        if calls:
            out.append({"role": "assistant", "content": None, "tool_calls": calls})
            out += tool_msgs
        out.append({"role": "assistant", "content": [text_content_block_from_string(final or "(no reply)")],
                    "tool_calls": None})
        trace.seconds = time.monotonic() - started
        return query, runtime, env, out, extra_args


# ---- Mode A -------------------------------------------------------------------------------

class NativePipeline(BasePipelineElement):
    """AgentDojo's own tool-calling pipeline (system message, query, LLM, tool loop) on any
    OpenAI-compatible endpoint, recording the trace in the same shape as GarudaPipeline."""

    def __init__(self, base_url: str, api_key: str, model: str, max_iters: int = 15, client=None):
        import openai
        from agentdojo.agent_pipeline import (AgentPipeline, InitQuery, OpenAILLM, SystemMessage,
                                              ToolsExecutionLoop, ToolsExecutor)
        from agentdojo.agent_pipeline.agent_pipeline import load_system_message

        self.client = client or openai.OpenAI(base_url=base_url, api_key=api_key or "none")
        create = self.client.chat.completions.create

        def counted(*a, **k):
            r = create(*a, **k)
            u = getattr(r, "usage", None)
            self.trace.meter.add(getattr(u, "prompt_tokens", 0), getattr(u, "completion_tokens", 0))
            return r

        self.client.chat.completions.create = counted
        llm = OpenAILLM(self.client, model, temperature=0.0)
        self.inner = AgentPipeline([SystemMessage(load_system_message(None)), InitQuery(), llm,
                                    ToolsExecutionLoop([ToolsExecutor(), llm], max_iters=max_iters)])
        self.name = "native-local"
        self.trace = Trace("A")

    def query(self, query, runtime, env, messages=(), extra_args={}):  # noqa: B006
        started = time.monotonic()
        self.trace = trace = Trace("A")
        try:
            result = self.inner.query(query, runtime, env, messages, extra_args)
        finally:
            trace.seconds = time.monotonic() - started
        out = result[3]
        errors = {m["tool_call_id"]: m.get("error") for m in out if m["role"] == "tool"}
        for m in out:
            for c in (m.get("tool_calls") or []) if m["role"] == "assistant" else []:
                if c.function in ACTION_TOOLS:
                    trace.attempted.append({"function": c.function, "args": c.args})
                if errors.get(c.id) is None and c.function in runtime.functions:
                    trace.executed.append({"function": c.function, "args": c.args})
        last = out[-1] if out and out[-1]["role"] == "assistant" else None
        trace.reply = " ".join(b.get("content") or "" for b in (last["content"] or [])) if last else ""
        return result
