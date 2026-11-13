"""Test doubles: scripted model gateway, fake engine runner, session factory."""
from __future__ import annotations

import json
import os
import re
import subprocess
from dataclasses import dataclass, field

from pipeline.core.config import Settings
from pipeline.core.errors import PipelineError
from pipeline.core.models import ModelResult
from pipeline.core.progress import ROLE_PHASE, PhaseEmitter
from pipeline.core.registry import Registry
from pipeline.graph.build import build, run_turn
from pipeline.graph.session import Session
from pipeline.sinks.policy_engine import Directory, PolicyEngineSink

SAVINGS = "0x1111111111111111111111111111111111111111"
DAILY = "0x2222222222222222222222222222222222222222"
ADDR = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"          # valid EIP-55
ADDR2 = "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359"         # valid EIP-55


def settings_for_tests(**over) -> Settings:
    base = dict(backends=("local",), allow_cloud=False, default_payer="savings",
                engine_cmd=("policy-engine",), network="anvil")
    base.update(over)
    return Settings(**base)


def route(mode="act", utilities=("eth_transfer",), reply=None) -> dict:
    return {"mode": mode, "utilities": list(utilities) if mode in ("act", "answer_pending") else [], "reply": reply}


def plan(payee=None, amount=None, unit=None, kind=None, payer=None, words=None, missing=(), unsupported=None,
         empty=False) -> dict:
    if kind is None and payee is not None:
        kind = "address" if payee.startswith("<ADDR_") else "document" if payee.startswith("$doc") else "name"
    calls = [] if empty else [{"payer": payer, "payee_kind": kind, "payee": payee, "amount": amount,
                               "amount_words": words, "unit": unit}]
    return {"calls": calls, "missing": list(missing), "unsupported": unsupported}


def payments(*items) -> dict:
    return {"payments": [dict(address=a, amount=m, unit=u, name=n) for a, m, u, n in items]}


@dataclass
class Scripted(PhaseEmitter):
    """Gateway double: pops scripted outputs per role and records every call.
    Emits the same progress phases as ModelGateway."""
    script: dict[str, list] = field(default_factory=dict)
    calls: list[dict] = field(default_factory=list)

    def push(self, role: str, *outputs) -> "Scripted":
        self.script.setdefault(role, []).extend(outputs)
        return self

    def invoke_json(self, role, system, messages, schema, masker=None, cloud_allowed=True):
        with self.phase(ROLE_PHASE.get(role)):
            return self._invoke_json(role, system, messages, schema)

    def _invoke_json(self, role, system, messages, schema):
        self.calls.append({"role": role, "system": system, "messages": [m.content for m in messages],
                           "schema": schema})
        queue = self.script.get(role) or []
        if not queue:
            raise PipelineError("E_MODEL_UNAVAILABLE", detail=f"no scripted output for {role}")
        out = queue.pop(0)
        if isinstance(out, Exception):
            raise out
        out = out(system, messages) if callable(out) else out
        return ModelResult(out, "local", "scripted")


class FakeRunner:
    """Stands in for subprocess.run when the sink calls the engine."""

    def __init__(self, exit_code=0, payers=None, payees=None, list_ok=True):
        self.exit_code = exit_code
        self.list_ok = list_ok
        self.payers = payers if payers is not None else {"savings": SAVINGS, "daily": DAILY}
        self.payees = payees if payees is not None else {"alice": ADDR2, "bob": "0x3333333333333333333333333333333333333333"}
        self.runs: list[dict] = []
        self.lists: list[str] = []      # "payer" / "payee", one per `<what> list` call

    def __call__(self, cmd, **kw):
        if cmd[-1] == "list":
            self.lists.append(cmd[-2])
            if not self.list_ok:
                raise FileNotFoundError(cmd[0])
            if cmd[-2] == "payer":
                out = "".join(f"{n:<16} {a}  keystore: {n}-ks\n" for n, a in self.payers.items())
            else:
                out = f"{'name':<16} {'address':<42}  {'per-tx cap':>14}  {'weekly cap':>14}\n"
                out += "".join(f"{n:<16} {a}  {'-':>14}  {'-':>14}\n" for n, a in self.payees.items())
            return subprocess.CompletedProcess(cmd, 0, stdout=out, stderr="")
        i = cmd.index("run")
        path = cmd[i + 1]
        m = re.match(r"^/mnt/([a-z])/(.*)$", path)
        if m and os.name == "nt":  # a WSL path handed to wsl.exe: read it from the Windows side
            path = f"{m.group(1).upper()}:\\" + m.group(2).replace("/", "\\")
        with open(path, encoding="utf-8") as f:
            payload = json.load(f)
        self.runs.append({"cmd": list(cmd), "payload": payload, "path": path, "network": cmd[i + 3]})
        return subprocess.CompletedProcess(cmd, self.exit_code)


def make_session(gateway=None, runner=None, settings=None, documents=None, progress=None) -> Session:
    settings = settings or settings_for_tests()
    gateway = gateway or Scripted()
    runner = runner or FakeRunner()
    registry = Registry.load(settings.utilities, gateway=gateway, settings=settings)
    sink = PolicyEngineSink(settings, runner=runner)
    if progress is not None:
        gateway.progress = progress
        sink.progress = progress
    session = Session(settings=settings, gateway=gateway, registry=registry, sinks={"policy_engine": sink},
                      directory=sink.directory(), emit=lambda text: None)
    for name, text in (documents or {}).items():
        session.add_document(name, text)
    return session


class Chat:
    """Drive the graph like the CLI does."""

    def __init__(self, session: Session):
        self.session = session
        self.graph = build(session)
        self.log: list[tuple[str, str, str]] = []

    def say(self, text: str) -> tuple[str, str]:
        reply, outcome = run_turn(self.graph, self.session, text)
        self.log.append((text, reply, outcome))
        return reply, outcome
