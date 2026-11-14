import json
import os

import pytest
from langchain_core.language_models.fake_chat_models import GenericFakeChatModel
from langchain_core.messages import AIMessage, HumanMessage

from pipeline.core import config
from pipeline.core.config import Settings, ollama_has
from pipeline.core.errors import PipelineError
from pipeline.core.jsonparse import extract_object
from pipeline.core.models import ModelGateway
from pipeline.core.security.vault import CloudMasker

SCHEMA = {
    "type": "object", "additionalProperties": False, "required": ["n"],
    "properties": {"n": {"type": "integer"}},
}


class Recorder:
    """Chat model double that records its input."""

    def __init__(self, replies):
        self.replies = list(replies)
        self.seen = []

    def invoke(self, messages):
        self.seen.append([m.content for m in messages])
        r = self.replies.pop(0)
        if isinstance(r, Exception):
            raise r
        return AIMessage(r)


def gateway(local=None, cloud=None, **settings):
    s = Settings(**{"backends": ("local", "cloud"), "allow_cloud": True, "openrouter_api_key": "k", "local_probe": False, **settings})
    models = {"local": local, "cloud": cloud}
    return ModelGateway(s, factory=lambda backend, role, schema: models[backend])


def test_langchain_fake_model_through_gateway():
    fake = GenericFakeChatModel(messages=iter([AIMessage('Sure! ```json\n{"n": 2}\n```')]))
    r = gateway(local=fake).invoke_json("pllm", "sys", [HumanMessage("hi")], SCHEMA)
    assert r.data == {"n": 2} and r.backend == "local"


def test_invalid_output_gets_one_repair_attempt():
    local = Recorder(['{"n": "two"}', '{"n": 2}'])
    r = gateway(local=local).invoke_json("pllm", "sys", [HumanMessage("hi")], SCHEMA)
    assert r.data == {"n": 2}
    assert "didn't match the schema" in local.seen[1][-1]


def test_local_failure_falls_back_to_cloud():
    r = gateway(local=Recorder([ConnectionError("down")]), cloud=Recorder(['{"n": 3}'])).invoke_json(
        "pllm", "sys", [HumanMessage("x")], SCHEMA)
    assert r.backend == "cloud" and r.data == {"n": 3}


def test_cloud_input_is_masked_and_output_unmasked():
    schema = {"type": "object", "additionalProperties": False, "required": ["who"], "properties": {"who": {"type": "string"}}}
    cloud = Recorder(['{"who": "<PAYEE_1>"}'])
    g = gateway(local=Recorder([TimeoutError()]), cloud=cloud)
    m = CloudMasker(wallet_names=["savings"], payee_names=["alice"])
    r = g.invoke_json("pllm", "KNOWN PAYEES: [\"alice\"]", [HumanMessage("pay alice from savings")], schema, masker=m)
    sent = json.dumps(cloud.seen)
    assert "alice" not in sent and "savings" not in sent
    assert r.data == {"who": "alice"}


def test_both_backends_failing_is_model_unavailable():
    g = gateway(local=Recorder([OSError()]), cloud=Recorder(["nope", "still nope"]))
    with pytest.raises(PipelineError) as e:
        g.invoke_json("pllm", "s", [HumanMessage("x")], SCHEMA)
    assert e.value.code == "E_MODEL_UNAVAILABLE"
    assert "local: OSError" in e.value.message and "cloud: output didn't match" in e.value.message


def test_cloud_is_skipped_without_opt_in():
    g = gateway(local=Recorder([OSError()]), cloud=Recorder(['{"n": 1}']), allow_cloud=False)
    with pytest.raises(PipelineError):
        g.invoke_json("pllm", "s", [HumanMessage("x")], SCHEMA)


def test_cloud_roles_can_exclude_the_qllm():
    g = gateway(local=Recorder([OSError()]), cloud=Recorder(['{"n": 1}']), cloud_roles=("pllm",))
    with pytest.raises(PipelineError):
        g.invoke_json("qllm", "s", [HumanMessage("x")], SCHEMA)


def test_no_backend_configured():
    g = gateway(backends=("cloud",), allow_cloud=False)
    with pytest.raises(PipelineError) as e:
        g.invoke_json("pllm", "s", [], SCHEMA)
    assert "no backend" in e.value.message


@pytest.mark.parametrize("text,obj", [
    ('{"a": 1}', {"a": 1}),
    ('noise {"a": {"b": "}"}} trailing', {"a": {"b": "}"}}),
    ("```json\n{\"a\": [1, 2]}\n```", {"a": [1, 2]}),
    ("no json here", None),
    ("[1, 2]", None),
])
def test_extract_object(text, obj):
    assert extract_object(text) == obj


def test_tracing_is_forced_off():
    assert os.environ.get("LANGSMITH_TRACING") == "false"
    assert "LANGSMITH_API_KEY" not in os.environ


def test_settings_from_env(monkeypatch):
    for k, v in {"PIPELINE_BACKENDS": "cloud", "PIPELINE_ALLOW_CLOUD": "1", "OPENROUTER_API_KEY": " k ",
                 "PIPELINE_DEFAULT_PAYER": "Savings", "PIPELINE_NETWORK": "anvil",
                 "POLICY_ENGINE_SOCKET": "/tmp/e.sock"}.items():
        monkeypatch.setenv(k, v)
    s = Settings.from_env(env_file=None)
    assert s.backends == ("cloud",) and s.cloud_enabled("pllm") and not s.local_enabled()
    assert s.default_payer == "savings" and s.network == "anvil"
    assert s.engine_socket == "/tmp/e.sock"
    assert s.openrouter_api_key == "k"


def test_api_key_is_not_in_repr():
    assert "supersecret" not in repr(Settings(openrouter_api_key="supersecret"))


@pytest.mark.parametrize("bad", [{"network": "mainnet"}, {"backends": ("gpu",)}, {"cloud_roles": ("chat2",)}])
def test_settings_validation(bad):
    with pytest.raises(PipelineError):
        Settings(**bad)


def test_local_is_skipped_when_ollama_is_not_running():
    assert not ollama_has("http://127.0.0.1:9", ("qwen2.5:7b-instruct",), timeout=0.2)
    s = Settings(backends=("local", "cloud"), ollama_host="http://127.0.0.1:9")
    assert not s.local_enabled()
    assert Settings(backends=("local",), local_probe=False).local_enabled()


def test_disable_tracing_respects_opt_in(monkeypatch):
    monkeypatch.setenv("PIPELINE_ALLOW_TRACING", "1")
    monkeypatch.setenv("LANGSMITH_TRACING", "true")
    config.disable_tracing()
    assert os.environ["LANGSMITH_TRACING"] == "true"
