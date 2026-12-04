"""End-to-end ModelGateway transport selection for the wallet-owned UDS proxy."""
from __future__ import annotations

import dataclasses
import json
import socket
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
from langchain_core.messages import HumanMessage

from pipeline.core.config import Endpoint, ModelRef, RoleModels, Settings
from pipeline.core.errors import PipelineError
from pipeline.core.models import ModelGateway, _UDS_CLIENTS

pytestmark = pytest.mark.unit

SCHEMA = {
    "type": "object", "required": ["n"],
    "properties": {"n": {"type": "integer"}},
}


def _invoke(settings: Settings, role: str):
    return ModelGateway(settings).invoke_json(
        role, "A fixed test system prompt.", [HumanMessage("return n")], SCHEMA,
    )


class _ProviderHandler(BaseHTTPRequestHandler):
    seen = []

    def log_message(self, *_args):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        type(self).seen.append((self.path, self.headers.get("Authorization"), json.loads(body)))
        payload = {
            "id": "provider-test", "object": "chat.completion", "created": 1,
            "model": "mock-model", "choices": [{"index": 0,
                "message": {"role": "assistant", "content": '{"n":7}'},
                "finish_reason": "stop"}],
        }
        data = json.dumps(payload).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


class _Provider:
    def __enter__(self):
        _ProviderHandler.seen = []
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), _ProviderHandler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        return self

    def __exit__(self, *_args):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()

    @property
    def url(self):
        return f"http://127.0.0.1:{self.server.server_port}/v1"


class _UnixProvider:
    def __init__(self, path: Path, expected: int = 1):
        self.path = path
        self.expected = expected
        self.seen = []
        self.ready = threading.Event()
        self.stop = threading.Event()

    def __enter__(self):
        self.listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.listener.bind(str(self.path))
        self.listener.listen()
        self.listener.settimeout(0.1)
        self.thread = threading.Thread(target=self._serve, daemon=True)
        self.thread.start()
        assert self.ready.wait(2)
        return self

    def __exit__(self, *_args):
        self.stop.set()
        self.thread.join(timeout=2)
        self.listener.close()
        self.path.unlink(missing_ok=True)

    def _serve(self):
        self.ready.set()
        while not self.stop.is_set() and len(self.seen) < self.expected:
            try:
                conn, _ = self.listener.accept()
            except TimeoutError:
                continue
            with conn:
                reader = conn.makefile("rb")
                request_line = reader.readline().decode().strip()
                headers = {}
                while (line := reader.readline()) not in (b"\r\n", b""):
                    name, value = line.decode().split(":", 1)
                    headers[name.strip().lower()] = value.strip()
                body = reader.read(int(headers["content-length"]))
                self.seen.append((request_line, headers, json.loads(body)))
                payload = {
                    "id": "uds-test", "object": "chat.completion", "created": 1,
                    "model": "mock-zkapi", "choices": [{"index": 0,
                        "message": {"role": "assistant", "content": '{"n":7}'},
                        "finish_reason": "stop"}],
                }
                data = json.dumps(payload).encode()
                conn.sendall(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                    + f"Content-Length: {len(data)}\r\nConnection: close\r\n\r\n".encode()
                    + data
                )


def _normal_settings(provider_url: str) -> Settings:
    from pydantic import SecretStr

    role = RoleModels(ModelRef("remote", "mock-model", "mock"))
    return Settings(
        pllm=role, qllm=role,
        remote={"mock": Endpoint(provider_url, SecretStr("normal-provider-secret"))},
        local_probe=False,
    )


def _zkapi_settings(path: Path, provider_url: str) -> Settings:
    from pydantic import SecretStr

    # Keep both a remote primary and fallback configured: zkAPI mode must override both.
    role = RoleModels(
        ModelRef("remote", "selected-model", "mock"),
        ModelRef("remote", "fallback-model", "mock"),
        "auto",
    )
    return Settings(
        pllm=role, qllm=role,
        remote={"mock": Endpoint(provider_url, SecretStr("normal-provider-secret"))},
        local_probe=False, inference_mode="zkapi", wallet_proxy_socket=str(path),
    )


def test_wallet_pipeline_config_selects_zkapi_mode_and_requires_its_socket(tmp_path):
    from pipeline.serve import settings_from

    cfg = {
        "pllm": {"primary": {"backend": "local", "model": "planner"}},
        "qllm": {"primary": {"backend": "local", "model": "extractor"}},
        "remote": {},
        "inference": {"mode": "zkapi", "proxy_socket": str(tmp_path / "wallet.sock")},
    }
    settings = settings_from(cfg)
    assert settings.inference_mode == "zkapi"
    assert settings.wallet_proxy_socket == cfg["inference"]["proxy_socket"]
    with pytest.raises(PipelineError):
        settings_from({**cfg, "inference": {"mode": "zkapi", "proxy_socket": None}})


@pytest.mark.regression("pipeline D127")
def test_maximum_leaves_a_local_role_on_ollama(tmp_path, monkeypatch):
    from pipeline.core import models
    from pipeline.serve import settings_from

    cfg = {
        "pllm": {"primary": {"backend": "remote", "endpoint": "selected", "model": "planner"}},
        "qllm": {"primary": {"backend": "local", "model": "extractor"}},
        "remote": {},
        "inference": {"mode": "zkapi", "proxy_socket": str(tmp_path / "wallet.sock")},
    }
    settings = settings_from(cfg)
    local, zkapi = object(), object()
    monkeypatch.setitem(models.KINDS, "local", lambda *_: local)
    monkeypatch.setattr(models, "_zkapi", lambda *_: zkapi)
    make = models.default_factory(settings)
    assert make(settings.qllm.primary, "qllm", {}, 1) is local
    assert make(settings.pllm.primary, "pllm", {}, 1) is zkapi


@pytest.mark.integration
@pytest.mark.parametrize("role", ["pllm", "qllm"])
def test_normal_mode_uses_direct_provider_api_without_wallet_socket(role, tmp_path):
    missing_socket = tmp_path / "must-not-connect.sock"
    with _Provider() as provider:
        result = _invoke(_normal_settings(provider.url), role)
    assert result.data == {"n": 7} and result.backend == "remote"
    assert len(_ProviderHandler.seen) == 1
    path, auth, body = _ProviderHandler.seen[0]
    assert path == "/v1/chat/completions"
    assert auth == "Bearer normal-provider-secret"
    assert body["model"] == "mock-model"
    assert not missing_socket.exists()


@pytest.mark.integration
@pytest.mark.parametrize("role", ["pllm", "qllm"])
def test_zkapi_mode_uses_role_tagged_uds_and_returns_openai_response(role, tmp_path):
    _ProviderHandler.seen = []
    path = tmp_path / f"{role}.sock"
    with _Provider() as provider, _UnixProvider(path) as proxy:
        result = _invoke(_zkapi_settings(path, provider.url), role)
    assert result.data == {"n": 7} and result.backend == "zkapi"
    assert len(proxy.seen) == 1
    request_line, headers, body = proxy.seen[0]
    assert request_line == "POST /v1/chat/completions HTTP/1.1"
    assert headers["x-wallet-model-role"] == role
    assert headers["authorization"] == "Bearer zkapi-wallet-proxy"
    assert headers["authorization"] != "Bearer normal-provider-secret"
    assert body["model"] == "selected-model"
    # Constrained decoding: the reply schema goes to the provider, not only the prompt.
    fmt = body["response_format"]
    assert fmt["type"] == "json_schema" and fmt["json_schema"]["schema"]["required"] == ["n"]
    assert not _ProviderHandler.seen


@pytest.mark.integration
def test_zkapi_proxy_failure_does_not_fall_back_to_provider_api(tmp_path):
    path = tmp_path / "absent.sock"
    _ProviderHandler.seen = []
    with _Provider() as provider, pytest.raises(PipelineError) as error:
        _invoke(_zkapi_settings(path, provider.url), "pllm")
    assert error.value.code == "E_MODEL_UNAVAILABLE"
    assert "zkapi:selected-model" in error.value.message
    assert "zkAPI mode does not fall back to provider APIs" in error.value.message
    assert not _ProviderHandler.seen


# regression: policy-engine D227
@pytest.mark.integration
def test_zkapi_mode_keeps_a_local_extractor_on_ollama(tmp_path, monkeypatch):
    """zkAPI carries only remote inference: with a local extractor, only the planner goes
    through the wallet's proxy, and the extractor's call never touches it."""
    from langchain_core.messages import AIMessage
    from pipeline.core import models

    local_calls = []

    class _Ollama:
        def invoke(self, convo):
            local_calls.append(convo)
            return AIMessage('{"n":7}')

    monkeypatch.setitem(models.KINDS, "local", lambda *_: _Ollama())
    path = tmp_path / "zk.sock"
    with _Provider() as provider, _UnixProvider(path) as proxy:
        settings = dataclasses.replace(_zkapi_settings(path, provider.url),
                                       qllm=RoleModels(ModelRef("local", "qwen3.5:4b")))
        extractor = _invoke(settings, "qllm")
        assert extractor.backend == "local" and len(local_calls) == 1 and not proxy.seen
        planner = _invoke(settings, "pllm")
    assert planner.backend == "zkapi" and len(proxy.seen) == 1
    assert proxy.seen[0][1]["x-wallet-model-role"] == "pllm"
    assert not _ProviderHandler.seen


def test_wallet_uds_clients_are_closed_after_each_test():
    # A small hygiene guard: tests remove their entries so later tests don't retain socket clients.
    for key, client in list(_UDS_CLIENTS.items()):
        if key[0].startswith("/tmp/pytest-"):
            client.close()
            del _UDS_CLIENTS[key]


def test_the_wallets_zkapi_config_keeps_each_roles_backend():
    """The config the wallet sends in zkapi mode: a remote planner named only by its provider
    (no URL or key anywhere) and a local extractor. It parses, the planner goes through zkAPI
    and the extractor stays on Ollama.
    regression: policy-engine D230"""
    from pipeline.core.config import REMOTE_TIMEOUT
    from pipeline.core.models import via_zkapi

    settings = Settings.from_config({
        "pllm": {"primary": {"backend": "remote", "model": "some/planner", "endpoint": "openrouter"},
                 "fallback": None, "on_fail": "off"},
        "qllm": {"primary": {"backend": "local", "model": "qwen3.5:4b"}, "fallback": None, "on_fail": "off"},
        "remote": {},
        "inference": {"mode": "zkapi", "proxy_socket": "/run/user/1000/wallet/zkapi-proxy.sock"},
    })
    assert via_zkapi(settings, settings.pllm.primary)
    assert not via_zkapi(settings, settings.qllm.primary)
    assert settings.timeout_for(settings.pllm.primary) == REMOTE_TIMEOUT
    with pytest.raises(PipelineError):  # normal mode still needs the provider's entry
        Settings.from_config({
            "pllm": {"primary": {"backend": "remote", "model": "m", "endpoint": "openrouter"}},
            "qllm": {"primary": {"backend": "local", "model": "qwen3.5:4b"}},
        })
