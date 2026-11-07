"""P-LLM: trusted prompt in, schema-validated Plan out. Never sees untrusted text."""
from __future__ import annotations

import json
import urllib.request
from typing import Protocol

from pydantic import ValidationError

from .prompt import PlannerContext, build_system, build_user
from .schema import AskClarification, Plan


class Backend(Protocol):
    def complete(self, system: str, user: str, schema: dict) -> str: ...


class OllamaBackend:
    """Local Ollama with schema-constrained decoding, temperature 0."""

    def __init__(self, model: str = "qwen3:8b", host: str = "http://localhost:11434",
                 timeout: float = 60.0):
        self.model, self.host, self.timeout = model, host.rstrip("/"), timeout

    def complete(self, system: str, user: str, schema: dict) -> str:
        body = {
            "model": self.model,
            "stream": False,
            "think": False,
            "format": schema,
            "options": {"temperature": 0},
            "messages": [{"role": "system", "content": system},
                         {"role": "user", "content": user}],
        }
        req = urllib.request.Request(
            f"{self.host}/api/chat", data=json.dumps(body).encode(),
            headers={"Content-Type": "application/json"})
        with urllib.request.urlopen(req, timeout=self.timeout) as r:  # noqa: S310 (local)
            return json.loads(r.read())["message"]["content"]


FALLBACK = Plan(steps=[AskClarification(
    tool="ask_clarification",
    question="I couldn't turn that into a safe plan. Could you rephrase the request?")])


class Planner:
    def __init__(self, backend: Backend, max_attempts: int = 2):
        self.backend, self.max_attempts = backend, max_attempts
        self.schema = Plan.model_json_schema()
        self.system = build_system()

    def plan(self, prompt: str, ctx: PlannerContext) -> Plan:
        user = build_user(prompt, ctx)
        for _ in range(self.max_attempts):
            try:
                raw = self.backend.complete(self.system, user, self.schema)
                return Plan.model_validate_json(raw)
            except (ValidationError, ValueError, KeyError) as e:
                # Connection errors (OSError) are NOT caught: a down Ollama must be loud.
                # Feedback is only our own validation error type: trusted text.
                user += f"\n\nYour last output was invalid ({type(e).__name__}). Output valid JSON only."
        return FALLBACK  # fail closed: ask the human, never guess
