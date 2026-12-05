"""Engine reads through the wallet (reference/PIPELINE-STDIO.md, pipeline D49 and D55).

The pipeline never opens `engine.sock`. `RelayEngine` sends a `query` line; the wallet
forwards it to the engine (or refuses it) and sends the engine's `done` back. `connect()`
returns the engine's `ready` the wallet passed in `hello` or a later `ready` line.
Query rows and read results go to the user only, never back to a model.
"""
from __future__ import annotations

from dataclasses import dataclass
from typing import Protocol

from ..core.errors import PipelineError


@dataclass(frozen=True)
class Done:
    ok: bool
    code: str
    message: str
    data: object

    @classmethod
    def from_msg(cls, msg: dict) -> "Done":
        return cls(bool(msg.get("ok")), str(msg.get("code", "")), str(msg.get("message", "")), msg.get("data"))


class EngineClient(Protocol):
    """What `engine/context.py` needs from the engine."""

    def connect(self) -> dict: ...
    def query(self, what: str, **fields) -> Done: ...


class RelayEngine:
    """`EngineClient` over the wallet pipe. `channel` is serve.Channel."""

    def __init__(self, channel, ready: dict | None = None):
        self.channel = channel
        self.ready = ready

    def connect(self) -> dict:
        if not isinstance(self.ready, dict):
            raise PipelineError("E_ENGINE_UNREACHABLE", detail="the wallet has no engine connection")
        return self.ready

    def query(self, what: str, **fields) -> Done:
        return Done.from_msg(self.channel.ask({"type": "query", "query": {"what": what, **fields}}))


__all__ = ["Done", "EngineClient", "RelayEngine"]
