"""Model gateway: every model call in the pipeline goes through here.

Each role (pllm, qllm) has a primary model, an optional fallback and an
`on_fail` policy (Settings, from the wallet's `config`). A model is `local`
(Ollama) or `remote` (any OpenAI-compatible endpoint). The primary is tried
first; when it fails (unreachable, timed out, or JSON still invalid after one
repair) `on_fail` decides: `auto` uses the fallback, `off` reports the failure,
`ask` asks the user through `ask_fallback` (once / always / never; always and
never stick for the rest of the process).

Every remote call is masked: the caller's CloudMasker (or a PII-only one)
replaces names, PII and, for the Q-LLM, addresses with tokens, and the reply is
mapped back. Local calls aren't masked.

Output handling is the same for every backend and doesn't depend on the
provider supporting structured output (free OpenRouter models often don't):
the JSON Schema is put in the system prompt, the first JSON object in the reply
is parsed, and it is validated with jsonschema.

LangChain gives us the clients (ChatOllama, ChatOpenAI), message types and
transport retries; the fallback logic is ours because it has to mask, validate,
repair and ask between backends.
"""
from __future__ import annotations

import json
import logging
import threading
import time
from dataclasses import dataclass
from typing import Callable, Protocol, Sequence
from urllib.parse import urlsplit

from langchain_core.messages import AIMessage, BaseMessage, HumanMessage, SystemMessage

from . import config, schemas, telemetry
from .config import ModelRef, Settings
from .errors import PipelineError
from .jsonparse import extract_object
from .progress import ROLE_PHASE, PhaseEmitter
from .security.vault import CloudMasker

log = logging.getLogger("pipeline.models")

SCHEMA_INSTRUCTION = (
    "\n\nReply with ONLY one JSON object, no prose and no Markdown, that matches this JSON Schema "
    "(every listed property must be present; use null where the schema allows it):\n"
)
PING_SCHEMA = {"type": "object", "required": ["ok"], "properties": {"ok": {"type": "boolean"}}}
PING_TIMEOUT = 30.0   # long enough for Ollama to load a 7B model, short enough for a settings screen


class ChatLike(Protocol):
    def invoke(self, messages: Sequence[BaseMessage]) -> BaseMessage: ...


ChatFactory = Callable[[ModelRef, str, dict, float], ChatLike]   # (model, role, schema, timeout) -> chat model
# ask_fallback(role, failed {backend, model}, error, fallback {backend, model}) -> "once" | "always" | "never"
AskFallback = Callable[[str, dict, str, dict], str]


@dataclass(frozen=True)
class ModelResult:
    data: dict
    backend: str        # "local" | "remote" | "zkapi": the model that answered
    model: str


class _Failed(Exception):
    """A model didn't give a usable answer; the message is safe to show (no URL, no key)."""


# Size bounds that llama.cpp unrolls into grammar repetitions (`char{0,6000}`); large ones make it
# refuse the grammar ("number of repetitions exceeds sane defaults") and Ollama fail the call.
# Every reply is still validated against the full schema in `_call`, so the bounds still hold.
_GRAMMAR_UNSAFE = frozenset({"maxLength", "minLength", "maxItems", "minItems"})
_UDS_CLIENTS = {}
_UDS_CLIENTS_LOCK = threading.Lock()


def grammar_schema(node):
    """`node` without the size bounds Ollama's grammar can't take; everything else is kept."""
    if isinstance(node, dict):
        return {k: grammar_schema(v) for k, v in node.items() if k not in _GRAMMAR_UNSAFE}
    if isinstance(node, list):
        return [grammar_schema(v) for v in node]
    return node


def _local(settings: Settings, ref: ModelRef, role: str, schema: dict, timeout: float) -> ChatLike:
    from langchain_ollama import ChatOllama

    # The Q-LLM runs with thinking off (pipeline D115): reasoning before the extraction makes
    # it many times slower for little gain. A model that can't think gets no flag at all.
    think_off = role == "qllm" and config.ollama_thinks(settings.local_host, ref.model)
    return ChatOllama(
        model=ref.model,
        base_url=settings.local_host,
        temperature=0,
        format=grammar_schema(schema),
        num_ctx=settings.qllm_num_ctx if role == "qllm" else settings.pllm_num_ctx,
        reasoning=False if think_off else None,
        client_kwargs={"timeout": timeout},
    )


def _remote(settings: Settings, ref: ModelRef, role: str, schema: dict, timeout: float) -> ChatLike:
    from langchain_openai import ChatOpenAI
    from pydantic import SecretStr

    ep = settings.remote[ref.endpoint]
    extra = {}
    if urlsplit(ep.base_url).hostname == "openrouter.ai":
        extra["extra_body"] = {"provider": {"data_collection": "deny"}}
    if settings.proxy and not config.is_loopback(ep.base_url):
        # Through Tor (D185): explicit clients, so no environment variable decides the route.
        import httpx

        extra["http_client"] = httpx.Client(proxy=settings.proxy, timeout=timeout, trust_env=False)
        extra["http_async_client"] = httpx.AsyncClient(proxy=settings.proxy, timeout=timeout, trust_env=False)
    if urlsplit(ep.base_url).hostname == "api.groq.com" and role == "pllm":
        # Groq counts the requested completion against its per-minute token budget.
        extra["max_tokens"] = 2048
    return ChatOpenAI(
        model=ref.model,
        api_key=ep.key if ep.key.get_secret_value() else SecretStr("none"),   # local servers take any key
        base_url=ep.base_url,
        temperature=0,
        timeout=timeout,
        max_retries=2,
        **extra,
    )


def _zkapi(settings: Settings, ref: ModelRef, role: str, schema: dict, timeout: float) -> ChatLike:
    """Build an OpenAI-compatible client whose only transport is the wallet's UDS."""
    import httpx
    from langchain_openai import ChatOpenAI

    path = settings.wallet_proxy_socket
    if not path:
        raise ValueError("wallet proxy socket is not configured")
    key = (path, timeout)
    with _UDS_CLIENTS_LOCK:
        client = _UDS_CLIENTS.get(key)
        if client is None:
            client = httpx.Client(
                transport=httpx.HTTPTransport(uds=path),
                timeout=timeout,
                trust_env=False,
            )
            _UDS_CLIENTS[key] = client
    return ChatOpenAI(
        model=ref.model,
        api_key="zkapi-wallet-proxy",
        base_url="http://wallet-proxy/v1",
        temperature=0,
        timeout=timeout,
        max_retries=0,
        default_headers={"X-Wallet-Model-Role": role},
        http_client=client,
        # Constrained decoding where the provider supports it, as `format=` does locally:
        # every failed reply is a paid request. zkAPI passes `response_format` through, and
        # a provider without structured outputs ignores it; `_call` still validates.
        extra_body={"response_format": {"type": "json_schema", "json_schema": {
            "name": f"{role}_reply", "strict": False, "schema": grammar_schema(schema)}}},
    )


KINDS: dict[str, Callable[[Settings, ModelRef, str, dict, float], ChatLike]] = {"local": _local, "remote": _remote}


def via_zkapi(settings: Settings, ref: ModelRef) -> bool:
    """In Maximum privacy, only remote models go through the wallet's zkAPI socket.

    A local model still runs on Ollama (policy-engine D227).
    """
    return settings.inference_mode == "zkapi" and ref.backend == "remote"


def default_factory(settings: Settings) -> ChatFactory:
    def make(ref: ModelRef, role: str, schema: dict, timeout: float) -> ChatLike:
        kind = _zkapi if via_zkapi(settings, ref) else KINDS[ref.backend]
        return kind(settings, ref, role, schema, timeout)
    return make


def describe(exc: Exception) -> str:
    """A failure in words safe to show: never str(exc), which can carry a URL or part of a key."""
    code = getattr(exc, "status_code", None)
    if isinstance(code, int):
        return {401: "the key was refused (HTTP 401)", 403: "access denied (HTTP 403)",
                404: "model or endpoint not found (HTTP 404)",
                413: "request exceeds the provider's size limit (HTTP 413); try a new conversation or a model with a higher limit",
                429: "rate limited (HTTP 429)"}.get(code, f"HTTP {code}")
    name = type(exc).__name__
    if isinstance(exc, TimeoutError) or "Timeout" in name:
        return "timed out"
    if isinstance(exc, ConnectionError) or "Connect" in name:
        return "unreachable"
    return name


class ModelGateway(PhaseEmitter):
    def __init__(self, settings: Settings, factory: ChatFactory | None = None,
                 ask_fallback: AskFallback | None = None):
        self.settings = settings
        self.factory = factory or default_factory(settings)
        self.ask_fallback = ask_fallback
        # on_fail per role; "always" / "never" answers turn ask into auto / off for this process
        self.on_fail = {r: settings.role(r).on_fail for r in config.ROLES}

    def invoke_json(
        self,
        role: str,
        system: str,
        messages: Sequence[BaseMessage],
        schema: dict,
        masker: CloudMasker | None = None,
        cloud_allowed: bool = True,
    ) -> ModelResult:
        """`cloud_allowed=False`: this call may not use a remote model."""
        with self.phase(ROLE_PHASE.get(role)):
            rm = self.settings.role(role)
            args = (role, system, messages, schema, masker, cloud_allowed)
            try:
                return self._call(rm.primary, *args)
            except _Failed as exc:
                error = str(exc)
            model_label = f"zkapi:{rm.primary.model}" if via_zkapi(self.settings, rm.primary) else str(rm.primary)
            failed = f"{role} {model_label}: {error}"
            if via_zkapi(self.settings, rm.primary):
                raise PipelineError(
                    "E_MODEL_UNAVAILABLE",
                    detail=f"{failed}; zkAPI mode does not fall back to provider APIs",
                ) from None
            if rm.fallback is None:
                raise PipelineError("E_MODEL_UNAVAILABLE", detail=f"{failed}; no fallback is set")
            if not self._use_fallback(role, rm.primary, error, rm.fallback):
                raise PipelineError("E_MODEL_UNAVAILABLE", detail=f"{failed}; the fallback is off")
            telemetry.count("ef_pipeline_model_fallbacks_total", role=role)
            try:
                return self._call(rm.fallback, *args)
            except _Failed as exc:
                raise PipelineError("E_MODEL_UNAVAILABLE",
                                    detail=f"{failed}; fallback {rm.fallback}: {exc}") from None

    def _use_fallback(self, role: str, primary: ModelRef, error: str, fallback: ModelRef) -> bool:
        policy = self.on_fail[role]
        if policy != "ask":
            return policy == "auto"
        if self.ask_fallback is None:   # nobody to ask: don't fall back silently
            return False
        answer = self.ask_fallback(role, primary.label(), error, fallback.label())
        if answer in ("always", "never"):
            self.on_fail[role] = "auto" if answer == "always" else "off"
        return answer in ("once", "always")

    def _call(self, ref: ModelRef, role: str, system: str, messages: Sequence[BaseMessage], schema: dict,
              masker: CloudMasker | None, cloud_allowed: bool) -> ModelResult:
        """One model, in a `pipeline.model_call` span (reference/OBSERVABILITY.md): the role, backend,
        model name, how it ended and how long it took; never the prompt or the reply."""
        backend = "zkapi" if via_zkapi(self.settings, ref) else ref.backend
        started = time.monotonic()
        with telemetry.span("pipeline.model_call", **{"model.role": role, "model.backend": backend,
                                                      "model.name": ref.model}) as sp:
            outcome = "failed"
            try:
                result = self._call_model(ref, role, system, messages, schema, masker, cloud_allowed)
                outcome = "ok"
                return result
            finally:
                sp.set("model.outcome", outcome)
                if outcome != "ok":
                    sp.code("model_failed")
                telemetry.count("ef_pipeline_model_calls_total", role=role, backend=backend, outcome=outcome)
                telemetry.observe("ef_pipeline_model_seconds", time.monotonic() - started, role=role, backend=backend)

    def _call_model(self, ref: ModelRef, role: str, system: str, messages: Sequence[BaseMessage], schema: dict,
                    masker: CloudMasker | None, cloud_allowed: bool) -> ModelResult:
        remote = ref.backend == "remote"
        if remote and not cloud_allowed:
            raise _Failed("remote models aren't allowed for this call")
        s = self.settings
        if not remote and s.local_probe and not config.ollama_has(s.local_host, ref.model):
            raise _Failed(f"Ollama isn't running or {ref.model} isn't pulled")
        mask = (masker or CloudMasker()) if remote else None
        backend_name = "zkapi" if via_zkapi(self.settings, ref) else ref.backend
        sys_text = system + SCHEMA_INSTRUCTION + json.dumps(schema, separators=(",", ":"))
        convo: list[BaseMessage] = [SystemMessage(_m(mask, sys_text))]
        convo += [_mask_message(mask, m) for m in messages]
        try:
            llm = self.factory(ref, role, schema, s.timeout_for(ref))
        except Exception as exc:  # noqa: BLE001 - misconfigured client
            raise _Failed(describe(exc)) from None
        for attempt in range(2):
            try:
                try:
                    reply = llm.invoke(convo)
                except Exception as exc:
                    if not (remote and role == "pllm" and getattr(exc, "status_code", None) == 413):
                        raise
                    from ..pllm.planner import compact_prompt

                    compact = compact_prompt(system)
                    if compact == system:
                        raise
                    system = compact
                    compact_text = compact + SCHEMA_INSTRUCTION + json.dumps(schema, separators=(",", ":"))
                    convo[0] = SystemMessage(_m(mask, compact_text))
                    reply = llm.invoke(convo)
            except Exception as exc:  # noqa: BLE001 - network, auth, rate limit, provider errors
                log.warning("model call failed role=%s backend=%s error=%s", role, backend_name, type(exc).__name__)
                raise _Failed(self._why(exc, ref)) from None
            text = reply.content if isinstance(reply.content, str) else _join_content(reply.content)
            obj = extract_object(text)
            if obj is not None and mask is not None:
                obj = mask.unmask_obj(obj)
            problems = ["no JSON object in the reply"] if obj is None else schemas.errors(schema, obj)
            if not problems:
                log.info("model ok role=%s backend=%s attempt=%d", role, backend_name, attempt + 1)
                return ModelResult(obj, backend_name, ref.model)
            log.info("model output invalid role=%s backend=%s attempt=%d", role, backend_name, attempt + 1)
            convo = convo + [
                AIMessage(_m(mask, text[:4000])),
                HumanMessage(
                    "That reply didn't match the schema ("
                    + "; ".join(problems[:5])
                    + "). Reply again with ONLY the corrected JSON object."
                ),
            ]
        raise _Failed("output didn't match the schema")

    def _why(self, exc: Exception, ref: ModelRef) -> str:
        """describe(), naming Tor when a call through it couldn't connect (D185)."""
        why = describe(exc)
        if (why == "unreachable" and self.settings.inference_mode == "normal"
                and ref.backend == "remote" and self.settings.proxy
                and not config.is_loopback(self.settings.remote[ref.endpoint].base_url)):
            return ("unreachable through Tor: is tor running? Or turn \"Tor · chain and models\" off "
                    "in Preferences (F6)")
        return why

    def ping(self, role: str, which: str) -> dict:
        """One tiny real call to `role`'s primary or fallback with no user data, to test a setting."""
        rm = self.settings.role(role)
        ref = {"primary": rm.primary, "fallback": rm.fallback}.get(which)
        if ref is None:
            return {"ok": False, "backend": "", "model": "", "message": f"no {which} model is set for {role}"}
        backend = "zkapi" if via_zkapi(self.settings, ref) else ref.backend
        out = {"backend": backend, "model": ref.model}
        if ref.backend == "local":
            config.OLLAMA_CACHE.pop((self.settings.local_host, ref.model), None)   # re-probe on the next call
        try:
            llm = self.factory(ref, role, PING_SCHEMA, min(PING_TIMEOUT, self.settings.timeout_for(ref)))
            reply = llm.invoke([SystemMessage('Reply with exactly {"ok": true}'), HumanMessage("ping")])
        except Exception as exc:  # noqa: BLE001 - every failure is a ping result
            return {**out, "ok": False, "message": f"{ref}: {self._why(exc, ref)}"}
        text = reply.content if isinstance(reply.content, str) else _join_content(reply.content)
        obj = extract_object(text)
        if obj is None or schemas.errors(PING_SCHEMA, obj):
            return {**out, "ok": False, "message": f"{ref} answered, but not with the JSON asked for"}
        return {**out, "ok": True, "message": f"{ref} answered"}


def _m(mask: CloudMasker | None, text: str) -> str:
    return mask.mask(text) if mask is not None else text


def _mask_message(mask: CloudMasker | None, msg: BaseMessage) -> BaseMessage:
    if mask is None:
        return msg
    content = msg.content if isinstance(msg.content, str) else _join_content(msg.content)
    return type(msg)(content=mask.mask(content))


def _join_content(content) -> str:
    parts = []
    for p in content or []:
        if isinstance(p, str):
            parts.append(p)
        elif isinstance(p, dict) and isinstance(p.get("text"), str):
            parts.append(p["text"])
    return "".join(parts)
