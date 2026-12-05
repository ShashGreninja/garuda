"""Settings: model settings per role, plus the pipeline's own knobs.

Two ways in. `Settings.from_config` parses the `config` object the wallet sends
(reference/PIPELINE-STDIO.md section 5) and reads no files and no environment.
`Settings.from_env` is the dev and test seed: it maps the old variables
(`PLLM_MODEL`, `PIPELINE_BACKENDS`, `OPENROUTER_*`, ...) onto the same per-role
structure.

Importing this module also switches LangSmith tracing off, so no prompt can be
shipped to a tracing service by accident. Opt back in only with
PIPELINE_ALLOW_TRACING=1.
"""
from __future__ import annotations

import json
import os
import re
from dataclasses import dataclass, field, replace
from pathlib import Path
from urllib.parse import urlsplit

from pydantic import SecretStr

from .errors import PipelineError
from .paths import ENV_FILE

NETWORKS = ("sepolia", "anvil")
# pllm: the privileged planner (one call per user message). qllm: the quarantined extractor.
ROLES = ("pllm", "qllm")
BACKENDS = ("local", "remote")
REMOTE_TIMEOUT = 90  # seconds, for a remote model call
ON_FAIL = ("auto", "ask", "off")
LEVELS = ("easy", "medium", "hard")
OPENROUTER_BASE_URL = "https://openrouter.ai/api/v1"
DEFAULT_LOCAL_MODEL = "qwen2.5:7b-instruct"
LOOPBACK = ("127.0.0.1", "localhost")
ENDPOINT_NAME = re.compile(r"[A-Za-z0-9_.-]{1,64}")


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


def _bad(detail: str) -> PipelineError:
    return PipelineError("E_CONFIG", detail=detail)


@dataclass(frozen=True)
class ModelRef:
    backend: str                  # local | remote
    model: str
    endpoint: str | None = None   # remote only: a key of Settings.remote

    def label(self) -> dict:
        """What the wallet may show: backend and model, never a URL or key."""
        return {"backend": self.backend, "model": self.model}

    def __str__(self) -> str:
        return f"{self.backend}:{self.model}"


@dataclass(frozen=True)
class RoleModels:
    primary: ModelRef
    fallback: ModelRef | None = None
    on_fail: str = "off"          # auto | ask | off


@dataclass(frozen=True)
class Endpoint:
    """An OpenAI-compatible endpoint. The key is a SecretStr: repr and str show stars."""
    base_url: str
    key: SecretStr = field(default_factory=lambda: SecretStr(""), repr=False)
    timeout: float = 90.0


_LOCAL = RoleModels(ModelRef("local", DEFAULT_LOCAL_MODEL))


@dataclass(frozen=True)
class Settings:
    pllm: RoleModels = _LOCAL
    qllm: RoleModels = _LOCAL
    local_host: str = "http://127.0.0.1:11434"
    local_timeout: float = 60.0
    remote: dict[str, Endpoint] = field(default_factory=dict)
    # socks5h:// on this machine: remote model calls go through Tor (policy engine D185,
    # pipeline D94). None: direct. Local (Ollama) calls never use it.
    proxy: str | None = None
    qllm_num_ctx: int = 16384    # local Q-LLM context (tokens): a whole chunk plus its records must fit
    pllm_num_ctx: int = 16384    # local P-LLM context (tokens): the system prompt and catalog alone are ~7000
    default_payer: str | None = None
    engine_socket: str = "/run/policy-engine/engine.sock"
    inference_mode: str = "normal"
    wallet_proxy_socket: str | None = None
    network: str = "sepolia"
    max_message_chars: int = 2000
    memory_messages: int = 12
    interpreter_timeout: float = 600.0
    injection_level: str = "medium"   # document safety level: easy | medium | hard
    local_probe: bool = True     # False: don't ask Ollama whether the model is pulled (tests, fakes)

    def __post_init__(self) -> None:
        if self.injection_level not in LEVELS:
            raise _bad("the safety level must be easy, medium or hard")
        if self.network not in NETWORKS:
            raise _bad(f"network must be one of {', '.join(NETWORKS)}")
        if self.inference_mode not in ("normal", "zkapi"):
            raise _bad("inference.mode must be normal or zkapi")
        if self.inference_mode == "zkapi":
            if self.proxy is not None:
                raise _bad("proxy is only available in normal inference mode")
            if (not isinstance(self.wallet_proxy_socket, str)
                    or not self.wallet_proxy_socket.startswith("/")
                    or "\x00" in self.wallet_proxy_socket
                    or len(self.wallet_proxy_socket.encode()) >= 108):
                raise _bad("inference.proxy_socket must be an absolute Unix socket path")
        elif self.wallet_proxy_socket is not None:
            raise _bad("inference.proxy_socket is only available in zkapi mode")
        for role in ROLES:
            rm = self.role(role)
            if rm.on_fail not in ON_FAIL:
                raise _bad(f"{role}.on_fail must be auto, ask or off")
            for ref in (rm.primary, rm.fallback):
                if ref is None:
                    continue
                if ref.backend not in BACKENDS:
                    raise _bad(f"{role}: backend must be local or remote")
                # In zkapi mode a remote model goes through the wallet's proxy (D227), and the
                # wallet leaves the providers' URLs and keys out of the config.
                if ref.backend == "remote" and ref.endpoint not in self.remote and self.inference_mode != "zkapi":
                    raise _bad(f"{role}: remote endpoint {ref.endpoint!r} is not in remote")

    def role(self, name: str) -> RoleModels:
        if name not in ROLES:
            raise _bad(f"unknown model role {name!r}")
        return getattr(self, name)

    def reader_may_go_remote(self) -> bool:
        """Whether a document's lines could leave this machine: a remote Q-LLM, or a remote fallback
        it may use (pipeline D132). In Maximum privacy only remote models go through zkAPI and a
        local one stays on Ollama (D127), so the rule is the same in both modes."""
        rm = self.qllm
        return rm.primary.backend == "remote" or (
            rm.fallback is not None and rm.fallback.backend == "remote" and rm.on_fail != "off")

    def local_reader(self) -> "Settings | None":
        """These settings with only a local Q-LLM and no fallback, for a document that stays on
        this machine; None when no local model is set to read documents (pipeline D132)."""
        for ref in (self.qllm.primary, self.qllm.fallback):
            if ref is not None and ref.backend == "local":
                return replace(self, qllm=RoleModels(ref, None, "off"))
        return None

    def timeout_for(self, ref: ModelRef) -> float:
        if ref.backend == "local":
            return self.local_timeout
        ep = self.remote.get(ref.endpoint)  # none in zkapi mode
        return ep.timeout if ep else REMOTE_TIMEOUT

    # Only the old CLI banner (pipeline/__main__.py) reads these two; delete them with it.
    def local_enabled(self) -> bool:
        p = self.pllm.primary
        return p.backend == "local" and (not self.local_probe or ollama_has(self.local_host, p.model))

    def cloud_enabled(self, role: str) -> bool:
        rm = self.role(role)
        return any(r is not None and r.backend == "remote" for r in (rm.primary, rm.fallback))

    @classmethod
    def from_config(cls, cfg: dict) -> "Settings":
        """The wallet's `config` object (PIPELINE-STDIO section 5), strictly: unknown keys are refused."""
        _obj(cfg, "config", ("pllm", "qllm"), ("local", "remote", "safety", "default_payer", "proxy", "inference"))
        local = _obj(cfg.get("local", {}), "local", (), ("host", "timeout"))
        remote_raw = cfg.get("remote", {})
        if not isinstance(remote_raw, dict):
            raise _bad("remote must be an object")
        remote = {}
        for name, ep in remote_raw.items():
            if not ENDPOINT_NAME.fullmatch(name):
                raise _bad("remote endpoint names are 1-64 letters, digits, '_', '.' or '-'")
            _obj(ep, f"remote.{name}", ("base_url",), ("key", "timeout"))
            key = ep.get("key", "")
            if not isinstance(key, str):
                raise _bad(f"remote.{name}.key must be a string")
            remote[name] = Endpoint(_url(ep["base_url"], f"remote.{name}.base_url", loopback_only=False),
                                    SecretStr(key.strip()), _timeout(ep.get("timeout", REMOTE_TIMEOUT), f"remote.{name}.timeout"))
        payer = cfg.get("default_payer")
        if payer is not None and not isinstance(payer, str):
            raise _bad("default_payer must be a string or null")
        safety = cfg.get("safety", "medium")
        if safety not in LEVELS:
            raise _bad("safety must be easy, medium or hard")
        inference = _obj(cfg.get("inference", {}), "inference", (), ("mode", "proxy_socket"))
        mode = inference.get("mode", "normal")
        socket = inference.get("proxy_socket")
        if mode == "zkapi" and not isinstance(socket, str):
            raise _bad("inference.proxy_socket is required in zkapi mode")
        if mode == "normal" and socket is not None:
            raise _bad("inference.proxy_socket is only available in zkapi mode")
        return cls(
            pllm=_role(cfg["pllm"], "pllm"),
            qllm=_role(cfg["qllm"], "qllm"),
            local_host=_url(local.get("host", cls.local_host), "local.host", loopback_only=True),
            local_timeout=_timeout(local.get("timeout", 60), "local.timeout"),
            remote=remote,
            injection_level=safety,
            default_payer=(payer or "").strip().lower() or None,
            proxy=None if cfg.get("proxy") is None else _proxy(cfg["proxy"]),
            inference_mode=mode,
            wallet_proxy_socket=socket,
        )

    @classmethod
    def from_env(cls, env_file: Path | None = ENV_FILE) -> "Settings":
        """Dev and test seed. PIPELINE_BACKENDS gives the order (first = primary, second =
        fallback, on_fail auto). By default OpenRouter is tried first for the planner
        only, and requires PIPELINE_ALLOW_CLOUD=1 and a key."""
        if env_file is not None:
            load_env_file(env_file)
        e = os.environ.get
        order = tuple(dict.fromkeys(_list(e("PIPELINE_BACKENDS"), ("cloud", "local"))))
        if not order or any(b not in ("local", "cloud") for b in order):
            raise _bad("PIPELINE_BACKENDS must list local and/or cloud")
        cloud_roles = _list(e("PIPELINE_CLOUD_ROLES"), ("pllm",))
        if any(r not in ROLES for r in cloud_roles):
            raise _bad(f"unknown role(s) in PIPELINE_CLOUD_ROLES: {cloud_roles}")
        key = (e("OPENROUTER_API_KEY") or "").strip()
        cloud = e("PIPELINE_ALLOW_CLOUD") == "1" and bool(key)
        pllm_local = e("PLLM_MODEL") or DEFAULT_LOCAL_MODEL
        local_models = {"pllm": pllm_local, "qllm": e("QLLM_MODEL") or pllm_local}

        def role(r: str) -> RoleModels:
            refs = []
            for b in order:
                if b == "local":
                    refs.append(ModelRef("local", local_models[r]))
                elif cloud and r in cloud_roles:
                    model = e(f"OPENROUTER_MODEL_{r.upper()}") or e("OPENROUTER_MODEL") or "openrouter/free"
                    refs.append(ModelRef("remote", model, "openrouter"))
            refs = refs or [ModelRef("local", local_models[r])]
            return RoleModels(refs[0], refs[1] if len(refs) > 1 else None, "auto")

        return cls(
            pllm=role("pllm"),
            qllm=role("qllm"),
            local_host=e("OLLAMA_HOST") or cls.local_host,
            local_timeout=_float("PIPELINE_LOCAL_TIMEOUT", 60.0),
            remote={"openrouter": Endpoint(OPENROUTER_BASE_URL, SecretStr(key),
                                           _float("PIPELINE_CLOUD_TIMEOUT", 90.0))} if cloud else {},
            qllm_num_ctx=int(_float("QLLM_NUM_CTX", 16384)),
            pllm_num_ctx=int(_float("PLLM_NUM_CTX", 16384)),
            default_payer=(e("PIPELINE_DEFAULT_PAYER") or "").strip().lower() or None,
            engine_socket=e("POLICY_ENGINE_SOCKET") or cls.engine_socket,
            network=(e("PIPELINE_NETWORK") or "sepolia").strip().lower(),
            interpreter_timeout=_float("PIPELINE_INTERPRETER_TIMEOUT", 600.0),
            injection_level=(e("PIPELINE_INJECTION_LEVEL") or "medium").strip().lower(),
        )


def _obj(v, where: str, required=(), optional=()) -> dict:
    if not isinstance(v, dict):
        raise _bad(f"{where} must be an object")
    unknown = sorted(str(k)[:40] for k in v if k not in required and k not in optional)
    if unknown:
        raise _bad(f"unknown key(s) in {where}: {', '.join(unknown)}")
    missing = [k for k in required if k not in v]
    if missing:
        raise _bad(f"{where} is missing {', '.join(missing)}")
    return v


def _timeout(v, where: str) -> float:
    if isinstance(v, bool) or not isinstance(v, (int, float)) or not 0 < v <= 600:
        raise _bad(f"{where} must be a number of seconds between 0 and 600")
    return float(v)


def _url(v, where: str, loopback_only: bool) -> str:
    """https:// anywhere (unless loopback_only), plain http:// only to this machine. No user,
    query or fragment, so a URL can't carry a credential. The value is never echoed."""
    ok = False
    if isinstance(v, str):
        try:
            u = urlsplit(v)
            u.port  # noqa: B018 - raises ValueError on a bad port
            local = u.hostname in LOOPBACK
            ok = ((u.scheme == "https" and bool(u.hostname) and (local or not loopback_only))
                  or (u.scheme == "http" and local)) and not (u.username or u.password or u.query or u.fragment)
        except ValueError:
            ok = False
    if not ok:
        allowed = "http://127.0.0.1 or http://localhost" if loopback_only else \
            "https://, or http://127.0.0.1 / http://localhost,"
        raise _bad(f"{where} must be {allowed} with no user, query or fragment")
    return v.rstrip("/")


def is_loopback(url: str) -> bool:
    """Whether a URL points at this machine: such an endpoint never goes through Tor."""
    try:
        return urlsplit(url).hostname in (*LOOPBACK, "::1")
    except ValueError:
        return False


def _proxy(v) -> str:
    """The Tor proxy: socks5h:// (names resolved over Tor) to this machine with a port, and
    nothing else, so a remote proxy can't be slipped in. The value is never echoed."""
    ok = False
    if isinstance(v, str):
        try:
            u = urlsplit(v)
            ok = (u.scheme == "socks5h" and u.hostname in (*LOOPBACK, "::1") and bool(u.port)
                  and not (u.username or u.password or u.path.strip("/") or u.query or u.fragment))
        except ValueError:
            ok = False
    if not ok:
        raise _bad("proxy must be socks5h://127.0.0.1:<port> (or localhost) with nothing else")
    return v.rstrip("/")


def _ref(v, where: str) -> ModelRef:
    _obj(v, where, ("backend", "model"), ("endpoint",))
    backend, model, endpoint = v["backend"], v["model"], v.get("endpoint")
    if backend not in BACKENDS:
        raise _bad(f"{where}.backend must be local or remote")
    if not isinstance(model, str) or not model.strip() or len(model) > 200:
        raise _bad(f"{where}.model must be a model name")
    if backend == "remote" and not isinstance(endpoint, str):
        raise _bad(f"{where}.endpoint must name an entry of remote")
    if backend == "local" and endpoint is not None:
        raise _bad(f"{where}.endpoint is only for remote models")
    return ModelRef(backend, model.strip(), endpoint)


def _role(v, role: str) -> RoleModels:
    _obj(v, role, ("primary",), ("fallback", "on_fail"))
    fallback = v.get("fallback")
    return RoleModels(_ref(v["primary"], f"{role}.primary"),
                      None if fallback is None else _ref(fallback, f"{role}.fallback"),
                      v.get("on_fail", "off"))


OLLAMA_CACHE: dict[tuple[str, str], tuple[float, bool]] = {}
_OLLAMA_TTL = 60.0


def ollama_has(host: str, model: str, timeout: float = 1.5) -> bool:
    """Is an Ollama server reachable at `host` with `model` pulled?

    Cached per (host, model) for a minute so a missing server costs one short timeout,
    not one per call. The answer is never logged with the host.
    """
    import time
    import urllib.request

    key = (host, model)
    now = time.monotonic()
    hit = OLLAMA_CACHE.get(key)
    if hit is not None and now - hit[0] < _OLLAMA_TTL:
        return hit[1]
    ok = False
    try:
        with urllib.request.urlopen(host.rstrip("/") + "/api/tags", timeout=timeout) as resp:  # noqa: S310 - fixed path
            data = json.loads(resp.read(1_000_000) or b"{}")
        names = {m.get("name", "") for m in data.get("models", []) if isinstance(m, dict)}
        ok = model in names or f"{model}:latest" in names
    except Exception:  # noqa: BLE001 - not running, refused, bad JSON: all mean "no local model"
        ok = False
    OLLAMA_CACHE[key] = (now, ok)
    return ok


def ollama_thinks(host: str, model: str, timeout: float = 1.5) -> bool:
    """Does `model` on the Ollama server at `host` have a thinking mode?

    From the model's `capabilities` in `/api/show`. False when Ollama can't say, so the caller
    sends no `think` flag at all: some Ollama versions refuse one for a model that can't think.
    Cached like `ollama_has`.
    """
    import time
    import urllib.request

    key = (host, "think:" + model)
    now = time.monotonic()
    hit = OLLAMA_CACHE.get(key)
    if hit is not None and now - hit[0] < _OLLAMA_TTL:
        return hit[1]
    ok = False
    try:
        req = urllib.request.Request(host.rstrip("/") + "/api/show", data=json.dumps({"model": model}).encode(),
                                     headers={"Content-Type": "application/json"})
        with urllib.request.urlopen(req, timeout=timeout) as resp:  # noqa: S310 - fixed path
            data = json.loads(resp.read(5_000_000) or b"{}")
        ok = "thinking" in (data.get("capabilities") or [])
    except Exception:  # noqa: BLE001 - not running, unknown model, bad JSON: send no flag
        ok = False
    OLLAMA_CACHE[key] = (now, ok)
    return ok
