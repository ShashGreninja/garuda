"""How the pipeline talks to the person, for the session and the gate.

`UI` is the interface; `RelayUI` sends it to the wallet over stdout (reference/PIPELINE-STDIO.md
section 4); tests use `ScriptedUI`. Everything shown comes from code, never from a model,
except the P-LLM's chat reply, which goes back as `reply{chat}` and the wallet labels it.
The pipeline never asks for a password: `secret` exists only so the protocol stays one shape.
"""
from __future__ import annotations

import json
from typing import Protocol


class UI(Protocol):
    def say(self, text: str) -> None: ...
    def confirm(self, question: str, lines: list[str]) -> bool: ...
    def choose(self, question: str, options: list[str]) -> int | None: ...
    def secret(self, prompt: str) -> str | None: ...
    def show(self, title: str, data: object) -> None: ...


def as_text(data: object) -> str:
    return data if isinstance(data, str) else json.dumps(data, indent=2, ensure_ascii=False)


class RelayUI:
    """The `UI` over the wallet pipe. `channel` is serve.Channel: `send(msg)` and
    `ask(msg) -> value` (sends the line with a fresh `p` id and waits for its `answer`)."""

    def __init__(self, channel):
        self.channel = channel

    def say(self, text: str) -> None:
        self.channel.send({"type": "ui", "kind": "say", "text": str(text)})

    def show(self, title: str, data: object) -> None:
        self.channel.send({"type": "ui", "kind": "show", "title": str(title), "text": as_text(data)})

    def confirm(self, question: str, lines: list[str]) -> bool:
        value = self.channel.ask({"type": "ui", "kind": "confirm", "question": str(question),
                                  "lines": [str(ln) for ln in lines]})
        return value is True

    def choose(self, question: str, options: list[str]) -> int | None:
        value = self.channel.ask({"type": "ui", "kind": "choose", "question": str(question),
                                  "options": [str(o) for o in options]})
        ok = isinstance(value, int) and not isinstance(value, bool) and 0 <= value < len(options)
        return value if ok else None

    def secret(self, prompt: str) -> str | None:
        raise RuntimeError("the pipeline never asks for a secret: passwords stay in the wallet")

    def fallback(self, role: str, failed: dict, error: str, fallback: dict) -> str:
        """`ModelGateway`'s ask_fallback: the user picks once / always / never."""
        def pick(b):
            return {"backend": str((b or {}).get("backend", "")), "model": str((b or {}).get("model", ""))}
        value = self.channel.ask({"type": "ui", "kind": "fallback", "role": str(role), "failed": pick(failed),
                                  "error": str(error)[:300], "fallback": pick(fallback)})
        return value if value in ("once", "always", "never") else "never"


class ScriptedUI:
    """Test double: answers from queues and records everything it was shown."""

    def __init__(self, confirms=(), choices=(), secrets=()):
        self.confirms = list(confirms)
        self.choices = list(choices)
        self.secrets = list(secrets)
        self.said: list[str] = []
        self.asked: list[tuple[str, list[str]]] = []
        self.shown: list[tuple[str, object]] = []

    def say(self, text: str) -> None:
        self.said.append(text)

    def confirm(self, question: str, lines: list[str]) -> bool:
        self.asked.append((question, list(lines)))
        return self.confirms.pop(0) if self.confirms else False

    def choose(self, question: str, options: list[str]) -> int | None:
        self.asked.append((question, list(options)))
        return self.choices.pop(0) if self.choices else None

    def secret(self, prompt: str) -> str | None:
        self.asked.append((prompt, []))
        return self.secrets.pop(0) if self.secrets else None

    def show(self, title: str, data: object) -> None:
        self.shown.append((title, data))


__all__ = ["RelayUI", "ScriptedUI", "UI", "as_text"]
