"""Settings from the environment and `pipeline/.env`.

Importing this module also switches LangSmith tracing off, so no prompt can be
shipped to a tracing service by accident. Opt back in only with
PIPELINE_ALLOW_TRACING=1.
"""
from __future__ import annotations

import json
import os
import platform
import shlex
from dataclasses import dataclass, field
from pathlib import Path

from .errors import PipelineError
from .paths import ENV_FILE

NETWORKS = ("sepolia", "anvil")
ROLES = ("router", "planner", "reader")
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


def default_engine_cmd() -> list[str]:
    if platform.system() == "Windows":
        return ["wsl.exe", "-d", "Ubuntu", "--", "policy-engine"]
    return ["policy-engine"]


def parse_cmd(raw: str | None) -> list[str]:
    """POLICY_ENGINE_CMD: a JSON array (safest on Windows) or a shell-style string."""
    if raw is None or not raw.strip():
        return default_engine_cmd()
    raw = raw.strip()
    if raw.startswith("["):
        value = json.loads(raw)
        # `all([])` is True, so an empty list used to pass and crash `run` later (BUG-041).
        if not isinstance(value, list) or not value or not all(isinstance(v, str) and v for v in value):
            raise PipelineError("E_CONFIG", detail="POLICY_ENGINE_CMD must be a non-empty JSON array of strings")
        return value
    parts = shlex.split(raw, posix=platform.system() != "Windows")
    if not parts:
        raise PipelineError("E_CONFIG", detail="POLICY_ENGINE_CMD is empty")
    return parts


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
    cloud_timeout: float = 90.0
    default_payer: str | None = None
    utilities: tuple[str, ...] = ("eth_transfer",)
    engine_cmd: tuple[str, ...] = field(default_factory=lambda: tuple(default_engine_cmd()))
    engine_store: str | None = None
    network: str = "sepolia"
    max_message_chars: int = 2000
    memory_messages: int = 12
    max_clarify_rounds: int = 3

    def __post_init__(self) -> None:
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
        return "local" in self.backends

    def model_for(self, role: str, backend: str) -> str:
        if backend == "local":
            return self.qllm_model if role == "reader" else self.pllm_model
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
            cloud_timeout=_float("PIPELINE_CLOUD_TIMEOUT", 90.0),
            default_payer=(e("PIPELINE_DEFAULT_PAYER") or "").strip().lower() or None,
            utilities=_list(e("PIPELINE_UTILITIES"), ("eth_transfer",)),
            engine_cmd=tuple(parse_cmd(e("POLICY_ENGINE_CMD"))),
            engine_store=e("POLICY_ENGINE_STORE") or None,
            network=(e("PIPELINE_NETWORK") or "sepolia").strip().lower(),
        )
