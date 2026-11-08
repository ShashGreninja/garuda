"""Model transports. Every backend has one method: complete(system, user, schema) -> raw JSON text.

Design decisions:
* Local first and local only by default. The host must be loopback unless the user sets
  ALLOW_REMOTE_LLM=1. There is deliberately no automatic cloud fallback (the f0101_pllm
  branch fell back to Gemini): a silent fallback sends the user's request to a third party
  exactly when the local model misbehaves, which is a privacy and user-control failure.
  If the model is down, the pipeline stops ("fail closed").
* Schema-constrained decoding (Ollama `format`, OpenAI-compatible `response_format`)
  makes outputs parseable. It is NOT a security control: every output is re-validated.
* Stateless: each call is a fresh two-message conversation. No chat history, no tools.
"""
from __future__ import annotations

import http.client
import json
from typing import Protocol
from urllib.parse import urlsplit

from ..errors import ModelUnavailable, Rejected

LOOPBACK = {"127.0.0.1", "localhost", "::1"}


class Backend(Protocol):
    name: str

    def complete(self, system: str, user: str, schema: dict) -> str: ...


def _check_host(url: str, allow_remote: bool) -> tuple[str, str, int]:
    parts = urlsplit(url)
    if parts.scheme not in ("http", "https") or not parts.hostname:
        raise Rejected(f"LLM_HOST must be an http(s) URL, got {url!r}", code="config")
    if parts.hostname not in LOOPBACK and not allow_remote:
        raise Rejected(f"LLM_HOST {parts.hostname} is not loopback. Model inputs would leave this machine. "
                       "Set ALLOW_REMOTE_LLM=1 only if you accept that.", code="config")
    return parts.scheme, parts.hostname, parts.port or (443 if parts.scheme == "https" else 80)


def _post(url: str, path: str, body: dict, timeout: float, allow_remote: bool) -> dict:
    scheme, host, port = _check_host(url, allow_remote)
    conn_cls = http.client.HTTPSConnection if scheme == "https" else http.client.HTTPConnection
    conn = conn_cls(host, port, timeout=timeout)
    try:
        conn.request("POST", path, json.dumps(body), {"Content-Type": "application/json"})
        resp = conn.getresponse()
        data = resp.read(2_000_000)
        if resp.status != 200:
            raise ModelUnavailable(f"Local model returned HTTP {resp.status}. Is the model pulled? ({data[:200]!r})")
        return json.loads(data)
    except (OSError, http.client.HTTPException, json.JSONDecodeError) as exc:
        raise ModelUnavailable(f"Local model unreachable at {url} ({type(exc).__name__}). Start Ollama "
                               "or set LLM_BACKEND=mock for an offline dry run.") from exc
    finally:
        conn.close()


class OllamaBackend:
    def __init__(self, model: str, host: str, timeout: float, allow_remote: bool = False):
        self.model, self.host, self.timeout, self.allow_remote = model, host, timeout, allow_remote
        self.name = f"ollama:{model}"
        _check_host(host, allow_remote)

    def complete(self, system: str, user: str, schema: dict) -> str:
        body = {"model": self.model, "stream": False, "format": schema,
                "options": {"temperature": 0, "num_ctx": 8192, "seed": 7},
                "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}]}
        if self.model.startswith("qwen3"):
            body["think"] = False
        data = _post(self.host, "/api/chat", body, self.timeout, self.allow_remote)
        try:
            return data["message"]["content"]
        except (KeyError, TypeError) as exc:
            raise ModelUnavailable("Ollama response had no message content.") from exc


class OpenAICompatibleBackend:
    """llama.cpp server, LM Studio, vLLM, LocalAI... (/v1/chat/completions with json_schema)."""

    def __init__(self, model: str, host: str, timeout: float, allow_remote: bool = False):
        self.model, self.host, self.timeout, self.allow_remote = model, host, timeout, allow_remote
        self.name = f"openai-compatible:{model}"
        _check_host(host, allow_remote)

    def complete(self, system: str, user: str, schema: dict) -> str:
        body = {"model": self.model, "temperature": 0, "seed": 7,
                "response_format": {"type": "json_schema", "json_schema": {"name": "out", "schema": schema, "strict": True}},
                "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}]}
        data = _post(self.host, "/v1/chat/completions", body, self.timeout, self.allow_remote)
        try:
            return data["choices"][0]["message"]["content"]
        except (KeyError, IndexError, TypeError) as exc:
            raise ModelUnavailable("Model response had no message content.") from exc


class CallableBackend:
    """Test double: wraps a function (system, user, schema) -> str. Used by tests and attack suites."""

    def __init__(self, fn, name: str = "callable"):
        self.fn, self.name = fn, name
        self.calls: list[tuple[str, str]] = []

    def complete(self, system: str, user: str, schema: dict) -> str:
        self.calls.append((system, user))
        return self.fn(system, user, schema)


def make_backend(kind: str, model: str, cfg) -> Backend:
    if kind == "ollama":
        return OllamaBackend(model, cfg.llm_host, cfg.llm_timeout_s, cfg.allow_remote_llm)
    if kind in ("openai", "llamacpp", "openai-compatible"):
        return OpenAICompatibleBackend(model, cfg.llm_host, cfg.llm_timeout_s, cfg.allow_remote_llm)
    if kind == "mock":
        from .mock import mock_backend
        return mock_backend()
    raise Rejected(f"Unknown LLM_BACKEND {kind!r} (ollama | openai | mock)", code="config")
