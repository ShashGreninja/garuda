"""Stand-ins for the wallet side of docs/PIPELINE-STDIO.md.

`FakeEngine` answers engine reads the way the wallet relays them (`connect()` -> the engine's
`ready`, `query(what)` -> `Done`), for graph-level tests that use `ScriptedUI`.

`FakeWallet` is the other end of `serve.Server`'s stdin and stdout, in-process: lines queued
with `send()` are what the pipeline reads; every line the pipeline writes is kept in `got`,
and each `query` or `ui` question is answered at once (queries by its `FakeEngine`, questions
from the queues given), the way the wallet would.
"""
from __future__ import annotations

import json
from collections import deque

from pipeline.core.errors import PipelineError
from pipeline.engine.client import Done


class FakeEngine:
    def __init__(self, wallets=("savings",), payees=(("alice", "rent"), ("bob", None)), reads=True, up=True):
        self.wallets = list(wallets)
        self.payees = [{"name": n, "tag": t} for n, t in payees]
        self.reads = reads
        self.up = up
        self.queries: list[dict] = []

    def ready(self) -> dict | None:
        if not self.up:
            return None
        return {"type": "ready", "re": "c1", "version": 2, "network": "anvil", "chain_id": 31337,
                "payers": self.wallets, "password_set": True, "pipeline_reads": self.reads, "watchdog": True}

    def connect(self) -> dict:
        if not self.up:
            raise PipelineError("E_ENGINE_UNREACHABLE", detail="the wallet has no engine connection")
        return self.ready()

    def answer(self, query: dict) -> dict:
        self.queries.append(query)
        what = query.get("what")
        if what not in ("context", "schema", "recent"):
            return {"ok": False, "code": "refused", "message": "the wallet refuses that query", "data": None}
        if not self.reads:
            return {"ok": False, "code": "refused", "message": "pipeline reads are off", "data": None}
        if what == "context":
            data = {"wallets": self.wallets, "payees": self.payees,
                    "tags": sorted({p["tag"] for p in self.payees if p["tag"]}), "network": "anvil",
                    "mandates": [], "pending": 0, "assets": ["ETH", "USDT"]}
        elif what == "schema":
            data = {"tables": ["CREATE TABLE transactions (tx_id TEXT, amount_gwei INTEGER, occurred_at INTEGER)"],
                    "notes": "Use amount_gwei for sums."}
        else:
            data = {"rows": []}
        return {"ok": True, "code": "ok", "message": "", "data": data}

    def query(self, what: str, **fields) -> Done:
        return Done.from_msg(self.answer({"what": what, **fields}))


class FakeWallet:
    def __init__(self, engine: FakeEngine | None = None, confirms=(), choices=(), fallbacks=()):
        self.engine = engine or FakeEngine()
        self.answers = {"confirm": deque(confirms), "choose": deque(choices), "fallback": deque(fallbacks)}
        self.lines: deque[bytes] = deque()
        self.got: list[dict] = []

    # ---- what the pipeline reads ---------------------------------------------------------------
    def send(self, msg: dict | bytes) -> "FakeWallet":
        self.lines.append(msg if isinstance(msg, bytes) else json.dumps(msg).encode() + b"\n")
        return self

    def readline(self, limit: int = -1) -> bytes:
        if not self.lines:
            return b""                                      # EOF: the wallet closed stdin
        line = self.lines.popleft()
        if 0 < limit < len(line):
            self.lines.appendleft(line[limit:])
            line = line[:limit]
        return line

    # ---- what the pipeline writes --------------------------------------------------------------
    def write(self, data: bytes) -> int:
        for raw in data.splitlines():
            msg = json.loads(raw)
            self.got.append(msg)
            if msg["type"] == "query":
                self._reply({"type": "done", "re": msg["id"], **self.engine.answer(msg["query"])})
            elif msg["type"] == "ui" and msg["kind"] in self.answers:
                q = self.answers[msg["kind"]]
                self._reply({"type": "answer", "re": msg["id"], "value": q.popleft() if q else None})
        return len(data)

    def flush(self) -> None:
        pass

    def _reply(self, msg: dict) -> None:
        self.lines.appendleft(json.dumps(msg).encode() + b"\n")   # read before anything queued later

    def of(self, type_: str, **match) -> list[dict]:
        return [m for m in self.got if m["type"] == type_ and all(m.get(k) == v for k, v in match.items())]
