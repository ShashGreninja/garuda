"""Settings from the environment and `pipeline/.env`.

Importing this module also switches LangSmith tracing off, so no prompt can be
shipped to a tracing service by accident. Opt back in only with
PIPELINE_ALLOW_TRACING=1.
"""
from __future__ import annotations

import json
import os
from dataclasses import dataclass, field
from pathlib import Path

from .errors import PipelineError
from .paths import ENV_FILE

NETWORKS = ("sepolia", "anvil")
# pllm: the privileged planner (one call per user message). qllm: the quarantined extractor.
ROLES = ("pllm", "qllm")
BACKENDS = ("local", "cloud")
OPENROUTER_BASE_URL = "https://openrouter.ai/api/v1"


def disable_tracing() -> None:
    """Force tracing off unless the user explicitly opted in."""
    if os.environ.get("PIPELINE_ALLOW_TRACING") == "1":
        return
    for var in ("LANGSMITH_TRACING", "LANGCHAIN_TRACING_V2", "LANGCHAIN_TRACING"):
        os.environ[var] = "false"
    for var in ("LANGSMITH_API_KEY", "LANGCHAIN_API_KEY"):
        os.environ.pop(var, None)


disable_tracing()


def load_env_file(path: Path = ENV_FILE) -> None:
    """Load pipeline/.env without overriding variables already set."""
    if path.is_file():
        from dotenv import load_dotenv

        load_dotenv(path, override=False)


def _list(raw: str | None, default: tuple[str, ...]) -> tuple[str, ...]:
    if raw is None or not raw.strip():
        return default
    return tuple(p.strip() for p in raw.split(",") if p.strip())


def _float(name: str, default: float) -> float:
    raw = os.environ.get(name)
    if raw is None or not raw.strip():
        return default
    try:
        value = float(raw)
    except ValueError as exc:
        raise PipelineError("E_CONFIG", detail=f"{name} must be a number") from exc
    if value <= 0:
        raise PipelineError("E_CONFIG", detail=f"{name} must be positive")
    return value


@dataclass(frozen=True)
class Settings:
    pllm_model: str = "qwen2.5:7b-instruct"
    qllm_model: str = "qwen2.5:7b-instruct"
    ollama_host: str = "http://localhost:11434"
    backends: tuple[str, ...] = ("local", "cloud")
    allow_cloud: bool = False
    cloud_roles: tuple[str, ...] = ROLES
    openrouter_model: str = "openrouter/free"
    openrouter_role_models: dict[str, str] = field(default_factory=dict)
    openrouter_data_collection: str = "deny"
    openrouter_api_key: str = field(default="", repr=False)
    local_timeout: float = 60.0
    qllm_num_ctx: int = 16384    # local Q-LLM context (tokens): a whole chunk plus its records must fit
    cloud_timeout: float = 90.0
    default_payer: str | None = None
    engine_socket: str = "/run/policy-engine/engine.sock"
    network: str = "sepolia"
    max_message_chars: int = 2000
    memory_messages: int = 12
    interpreter_timeout: float = 600.0
    injection_level: str = "medium"   # document safety level: easy | medium | hard
    local_probe: bool = True     # False: trust PIPELINE_BACKENDS without asking Ollama (tests, fakes)

    def __post_init__(self) -> None:
        if self.injection_level not in ("easy", "medium", "hard"):
            raise PipelineError("E_CONFIG", detail="PIPELINE_INJECTION_LEVEL must be easy, medium or hard")
        if self.network not in NETWORKS:
            raise PipelineError("E_CONFIG", detail=f"network must be one of {', '.join(NETWORKS)}")
        bad = [b for b in self.backends if b not in BACKENDS]
        if bad or not self.backends:
            raise PipelineError("E_CONFIG", detail="PIPELINE_BACKENDS must list local and/or cloud")
        bad_roles = [r for r in self.cloud_roles if r not in ROLES]
        if bad_roles:
            raise PipelineError("E_CONFIG", detail=f"unknown role(s) in PIPELINE_CLOUD_ROLES: {bad_roles}")

    def cloud_enabled(self, role: str) -> bool:
        return (
            "cloud" in self.backends
            and self.allow_cloud
            and bool(self.openrouter_api_key)
            and role in self.cloud_roles
        )

    def local_enabled(self) -> bool:
        """Local Ollama is used only when it is listed AND answers with the model pulled."""
        if "local" not in self.backends:
            return False
        return not self.local_probe or ollama_has(self.ollama_host, (self.pllm_model, self.qllm_model))

    def model_for(self, role: str, backend: str) -> str:
        if backend == "local":
            return self.qllm_model if role == "qllm" else self.pllm_model
        return self.openrouter_role_models.get(role, self.openrouter_model)

    @classmethod
    def from_env(cls, env_file: Path | None = ENV_FILE) -> "Settings":
        if env_file is not None:
            load_env_file(env_file)
        e = os.environ.get
        pllm = e("PLLM_MODEL") or cls.pllm_model
        return cls(
            pllm_model=pllm,
            qllm_model=e("QLLM_MODEL") or pllm,
            ollama_host=e("OLLAMA_HOST") or cls.ollama_host,
            backends=_list(e("PIPELINE_BACKENDS"), ("local", "cloud")),
            allow_cloud=e("PIPELINE_ALLOW_CLOUD") == "1",
            cloud_roles=_list(e("PIPELINE_CLOUD_ROLES"), ROLES),
            openrouter_model=e("OPENROUTER_MODEL") or cls.openrouter_model,
            openrouter_role_models={
                r: e(f"OPENROUTER_MODEL_{r.upper()}") for r in ROLES if e(f"OPENROUTER_MODEL_{r.upper()}")
            },
            openrouter_data_collection=e("OPENROUTER_DATA_COLLECTION") or "deny",
            openrouter_api_key=(e("OPENROUTER_API_KEY") or "").strip(),
            local_timeout=_float("PIPELINE_LOCAL_TIMEOUT", 60.0),
            qllm_num_ctx=int(_float("QLLM_NUM_CTX", 16384)),
            cloud_timeout=_float("PIPELINE_CLOUD_TIMEOUT", 90.0),
            default_payer=(e("PIPELINE_DEFAULT_PAYER") or "").strip().lower() or None,
            engine_socket=e("POLICY_ENGINE_SOCKET") or cls.engine_socket,
            network=(e("PIPELINE_NETWORK") or "sepolia").strip().lower(),
            interpreter_timeout=_float("PIPELINE_INTERPRETER_TIMEOUT", 600.0),
            injection_level=(e("PIPELINE_INJECTION_LEVEL") or "medium").strip().lower(),
        )


_OLLAMA_CACHE: dict[tuple[str, tuple[str, ...]], tuple[float, bool]] = {}
_OLLAMA_TTL = 60.0


def ollama_has(host: str, models: tuple[str, ...], timeout: float = 1.5) -> bool:
    """Is an Ollama server reachable at `host` with every model in `models` pulled?

    Cached for a minute so a missing server costs one short timeout, not one per call.
    Only loopback hosts are probed without question; the answer is never logged with the host.
    """
    import time
    import urllib.request

    key = (host, tuple(sorted(set(models))))
    now = time.monotonic()
    hit = _OLLAMA_CACHE.get(key)
    if hit is not None and now - hit[0] < _OLLAMA_TTL:
        return hit[1]
    ok = False
    try:
        with urllib.request.urlopen(host.rstrip("/") + "/api/tags", timeout=timeout) as resp:  # noqa: S310 - fixed path
            data = json.loads(resp.read(1_000_000) or b"{}")
        names = {m.get("name", "") for m in data.get("models", []) if isinstance(m, dict)}
        names |= {n.split(":")[0] + ":latest" for n in names if ":" not in n}
        ok = all(m in names or f"{m}:latest" in names for m in key[1])
    except Exception:  # noqa: BLE001 - not running, refused, bad JSON: all mean "no local model"
        ok = False
    _OLLAMA_CACHE[key] = (now, ok)
    return ok
