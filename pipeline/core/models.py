"""Model gateway: every model call in the pipeline goes through here.

Per role (pllm, qllm) it tries the local Ollama model first, when Ollama is
running with the model pulled (`Settings.local_enabled`), then OpenRouter if the
cloud is enabled for that role. Before a cloud call the caller's CloudMasker
replaces names, PII (and, for the Q-LLM, addresses) with tokens; the reply is
mapped back afterwards.

Output handling is the same for every backend and doesn't depend on the
provider supporting structured output (free OpenRouter models often don't):
the JSON Schema is put in the system prompt, the first JSON object in the reply
is parsed, and it is validated with jsonschema. One repair attempt is made per
backend before moving to the next one.

LangChain gives us the clients (ChatOllama, ChatOpenAI), message types and
transport retries; the fallback loop is ours because it has to mask, validate
and repair between backends.
"""
from __future__ import annotations

import json
import logging
from dataclasses import dataclass
from typing import Callable, Protocol, Sequence

from langchain_core.messages import AIMessage, BaseMessage, HumanMessage, SystemMessage

from . import schemas
from .config import OPENROUTER_BASE_URL, Settings
from .errors import PipelineError
from .jsonparse import extract_object
from .progress import ROLE_PHASE, PhaseEmitter
from .security.vault import CloudMasker

log = logging.getLogger("pipeline.models")

SCHEMA_INSTRUCTION = (
    "\n\nReply with ONLY one JSON object, no prose and no Markdown, that matches this JSON Schema "
    "(every listed property must be present; use null where the schema allows it):\n"
)


class ChatLike(Protocol):
    def invoke(self, messages: Sequence[BaseMessage]) -> BaseMessage: ...


ChatFactory = Callable[[str, str, dict], ChatLike]   # (backend, role, schema) -> chat model


@dataclass(frozen=True)
class ModelResult:
    data: dict
    backend: str        # "local" | "cloud"
    model: str


def default_factory(settings: Settings) -> ChatFactory:
    def make(backend: str, role: str, schema: dict) -> ChatLike:
        model = settings.model_for(role, backend)
        if backend == "local":
            from langchain_ollama import ChatOllama

            return ChatOllama(
                model=model,
                base_url=settings.ollama_host,
                temperature=0,
                format=schema,
                num_ctx=settings.qllm_num_ctx if role == "qllm" else None,
                client_kwargs={"timeout": settings.local_timeout},
            )
        from langchain_openai import ChatOpenAI
        from pydantic import SecretStr

        return ChatOpenAI(
            model=model,
            api_key=SecretStr(settings.openrouter_api_key),
            base_url=OPENROUTER_BASE_URL,
            temperature=0,
            timeout=settings.cloud_timeout,
            max_retries=2,
            extra_body={"provider": {"data_collection": settings.openrouter_data_collection}},
        )

    return make


class ModelGateway(PhaseEmitter):
    def __init__(self, settings: Settings, factory: ChatFactory | None = None):
        self.settings = settings
        self.factory = factory or default_factory(settings)
        self.last_backend: str | None = None

    def backends_for(self, role: str, cloud_allowed: bool = True) -> list[str]:
        order = []
        for b in self.settings.backends:
            if b == "local" and self.settings.local_enabled():
                order.append("local")
            if b == "cloud" and cloud_allowed and self.settings.cloud_enabled(role):
                order.append("cloud")
        return order

    def invoke_json(
        self,
        role: str,
        system: str,
        messages: Sequence[BaseMessage],
        schema: dict,
        masker: CloudMasker | None = None,
        cloud_allowed: bool = True,
    ) -> ModelResult:
        with self.phase(ROLE_PHASE.get(role)):
            return self._invoke_json(role, system, messages, schema, masker, cloud_allowed)

    def _invoke_json(
        self,
        role: str,
        system: str,
        messages: Sequence[BaseMessage],
        schema: dict,
        masker: CloudMasker | None,
        cloud_allowed: bool,
    ) -> ModelResult:
        order = self.backends_for(role, cloud_allowed)
        if not order:
            raise PipelineError("E_MODEL_UNAVAILABLE", detail=f"no backend enabled for {role}; check PIPELINE_BACKENDS / PIPELINE_ALLOW_CLOUD / OPENROUTER_API_KEY")
        reasons: list[str] = []
        for backend in order:
            mask = masker if (backend == "cloud" and masker is not None) else None
            sys_text = system + SCHEMA_INSTRUCTION + json.dumps(schema, separators=(",", ":"))
            convo: list[BaseMessage] = [SystemMessage(_m(mask, sys_text))]
            convo += [_mask_message(mask, m) for m in messages]
            try:
                llm = self.factory(backend, role, schema)
            except Exception as exc:  # noqa: BLE001 - misconfigured client: try the next backend
                reasons.append(f"{backend}: {type(exc).__name__}")
                continue
            for attempt in range(2):
                try:
                    reply = llm.invoke(convo)
                except Exception as exc:  # noqa: BLE001 - network, auth, rate limit, provider errors
                    reasons.append(f"{backend}: {type(exc).__name__}")
                    log.warning("model call failed role=%s backend=%s error=%s", role, backend, type(exc).__name__)
                    break
                text = reply.content if isinstance(reply.content, str) else _join_content(reply.content)
                obj = extract_object(text)
                if obj is not None and mask is not None:
                    obj = mask.unmask_obj(obj)
                problems = ["no JSON object in the reply"] if obj is None else schemas.errors(schema, obj)
                if not problems:
                    self.last_backend = backend
                    log.info("model ok role=%s backend=%s attempt=%d", role, backend, attempt + 1)
                    return ModelResult(obj, backend, self.settings.model_for(role, backend))
                log.info("model output invalid role=%s backend=%s attempt=%d", role, backend, attempt + 1)
                if attempt == 0:
                    convo = convo + [
                        AIMessage(_m(mask, text[:4000])),
                        HumanMessage(
                            "That reply didn't match the schema ("
                            + "; ".join(problems[:5])
                            + "). Reply again with ONLY the corrected JSON object."
                        ),
                    ]
                else:
                    reasons.append(f"{backend}: output didn't match the schema")
        raise PipelineError("E_MODEL_UNAVAILABLE", detail="; ".join(reasons))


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
