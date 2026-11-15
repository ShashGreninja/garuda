"""How the pipeline talks to the person, for the gate and the engine client.

`UI` is the interface; `TerminalUI` is the CLI; tests use `ScriptedUI`. Everything
shown comes from code or from the engine's own fields, never from a model, except
the P-LLM's chat reply, which `say()` prints labelled as the assistant.
"""
from __future__ import annotations

import getpass
import json
from typing import Protocol


class UI(Protocol):
    def say(self, text: str) -> None: ...
    def confirm(self, question: str, lines: list[str]) -> bool: ...
    def choose(self, question: str, options: list[str]) -> int | None: ...
    def secret(self, prompt: str) -> str | None: ...
    def show(self, title: str, data: object) -> None: ...


class TerminalUI:
    def say(self, text: str) -> None:
        print(text)

    def confirm(self, question: str, lines: list[str]) -> bool:
        print(question)
        for ln in lines:
            print(f"  - {ln}")
        try:
            return input("Continue? [y/N] ").strip().lower() in ("y", "yes")
        except (EOFError, KeyboardInterrupt):
            print()
            return False

    def choose(self, question: str, options: list[str]) -> int | None:
        print(question)
        for i, opt in enumerate(options, start=1):
            print(f"  {i}. {opt}")
        try:
            raw = input(f"Pick 1-{len(options)} (or 'cancel'): ").strip().lower()
        except (EOFError, KeyboardInterrupt):
            print()
            return None
        if raw.isdigit() and 1 <= int(raw) <= len(options):
            return int(raw) - 1
        return None

    def secret(self, prompt: str) -> str | None:
        try:
            value = getpass.getpass(prompt + " (empty to cancel): ")
        except (EOFError, KeyboardInterrupt):
            print()
            return None
        return value or None

    def show(self, title: str, data: object) -> None:
        print(f"== {title} ==")
        print(data if isinstance(data, str) else json.dumps(data, indent=2, ensure_ascii=False))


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


__all__ = ["ScriptedUI", "TerminalUI", "UI"]
