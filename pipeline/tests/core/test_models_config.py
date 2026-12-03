import json
import os
import socket

import pytest
from hypothesis import given, settings as hsettings, strategies as st
from langchain_core.language_models.fake_chat_models import GenericFakeChatModel
from langchain_core.messages import AIMessage, HumanMessage

from pipeline.core import config
from pipeline.core import models
from pipeline.core.config import ModelRef, RoleModels, Settings, ollama_has
from pipeline.core.errors import PipelineError
from pipeline.core import jsonparse
from pipeline.core.jsonparse import extract_object
from pipeline.core.models import ModelGateway
from pipeline.core.security.vault import CloudMasker

pytestmark = pytest.mark.unit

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


GOOD = {
    "pllm": {"primary": {"backend": "local", "model": "qwen2.5:7b-instruct"},
             "fallback": {"backend": "remote", "endpoint": "openrouter", "model": "meta-llama/llama-3.3-70b-instruct"},
             "on_fail": "ask"},
    "qllm": {"primary": {"backend": "local", "model": "qwen2.5:7b-instruct"}, "fallback": None, "on_fail": "off"},
    "local": {"host": "http://127.0.0.1:11434", "timeout": 60},
    "remote": {"openrouter": {"base_url": "https://openrouter.ai/api/v1", "key": "sk-supersecret", "timeout": 90}},
    "safety": "medium",
    "default_payer": "Savings",
}
LOCAL, REMOTE = ModelRef("local", "small"), ModelRef("remote", "big", "or")


def settings(on_fail="auto", fallback=REMOTE, primary=LOCAL, **kw):
    from pipeline.core.config import Endpoint
    rm = RoleModels(primary, fallback, on_fail)
    return Settings(pllm=rm, qllm=rm, remote={"or": Endpoint("https://example.org/v1")}, local_probe=False, **kw)


def gateway(local=None, remote=None, ask=None, **kw):
    models_ = {"local": local, "remote": remote}
    return ModelGateway(settings(**kw), factory=lambda ref, role, schema, timeout: models_[ref.backend],
                        ask_fallback=ask)


def call(g, role="pllm", **kw):
    return g.invoke_json(role, "sys", [HumanMessage("hi")], SCHEMA, **kw)


@pytest.mark.regression("pipeline D74")
def test_planner_retries_oversized_prompt_without_losing_history_or_context():
    from pipeline.pllm.planner import Planner, PlannerContext

    error = RuntimeError()
    error.status_code = 413
    remote = Recorder([error, '{"kind":"chat","reply":"Hello","script":null,"schemas":null}'])
    planner = Planner(gateway(remote=remote, primary=REMOTE, fallback=None))
    planner.plan([HumanMessage("previous turn")], "hello", PlannerContext(network="sepolia"))
    full, compact = remote.seen
    assert len(compact[0]) < len(full[0])
    assert "network: sepolia" in compact[0] and "JSON Schema" in compact[0]
    assert compact[1:] == full[1:] == ["previous turn", "hello"]
    assert "amount of base to quote" in compact[0] and "\nEXAMPLES\n" not in compact[0]


@pytest.mark.regression("pipeline D74")
def test_compact_catalog_keeps_every_field_doc():
    from pipeline.catalog.spec import INTENTS, render

    compact = render(compact=True)
    assert len(compact) < len(render()) and "    e.g. " not in compact
    for s in INTENTS.values():
        for f in s.fields:
            assert f"    {f.name}" in compact and f.doc in compact, (s.name, f.name)


# ---- from_config -----------------------------------------------------------------

def test_from_config_parses_the_stdio_example():
    s = Settings.from_config(GOOD)
    assert s.pllm.primary == ModelRef("local", "qwen2.5:7b-instruct")
    assert s.pllm.fallback == ModelRef("remote", "meta-llama/llama-3.3-70b-instruct", "openrouter")
    assert s.pllm.on_fail == "ask" and s.qllm.fallback is None and s.qllm.on_fail == "off"
    assert s.remote["openrouter"].key.get_secret_value() == "sk-supersecret"
    assert s.local_host == "http://127.0.0.1:11434" and s.default_payer == "savings"
    assert s.injection_level == "medium"


def test_key_is_not_in_repr_or_str():
    s = Settings.from_config(GOOD)
    assert "supersecret" not in repr(s) and "supersecret" not in str(s)
    assert "supersecret" not in repr(s.remote["openrouter"])


def _with(path, value):
    cfg = json.loads(json.dumps(GOOD))
    *parents, last = path
    obj = cfg
    for p in parents:
        obj = obj[p]
    if value is KeyError:
        del obj[last]
    else:
        obj[last] = value
    return cfg


@pytest.mark.parametrize("path,value,words", [
    (("extra",), 1, "unknown key(s) in config: extra"),
    (("pllm", "temperature"), 0.5, "unknown key(s) in pllm"),
    (("pllm", "primary", "url"), "x", "unknown key(s) in pllm.primary"),
    (("remote", "openrouter", "headers"), {}, "unknown key(s) in remote.openrouter"),
    (("qllm",), KeyError, "config is missing qllm"),
    (("pllm", "primary", "backend"), "cloud", "backend must be local or remote"),
    (("pllm", "primary", "model"), "", "model must be a model name"),
    (("pllm", "fallback", "endpoint"), "groq", "'groq' is not in remote"),
    (("pllm", "fallback", "endpoint"), KeyError, "endpoint must name an entry of remote"),
    (("pllm", "primary", "endpoint"), "openrouter", "only for remote models"),
    (("pllm", "on_fail"), "sometimes", "on_fail must be auto, ask or off"),
    (("safety",), "extreme", "safety must be"),
    (("default_payer",), 7, "default_payer must be a string or null"),
    (("remote", "openrouter", "base_url"), "http://openrouter.ai/api/v1", "base_url must be https://"),
    (("remote", "openrouter", "base_url"), "http://127.0.0.1.evil.com/v1", "base_url must be https://"),
    (("remote", "openrouter", "base_url"), "https://u:p@example.org/v1", "base_url must be https://"),
    (("remote", "openrouter", "base_url"), "https://example.org/v1?key=sk-x", "no user, query or fragment"),
    (("remote", "openrouter", "timeout"), True, "timeout must be a number"),
    (("remote", "openrouter", "timeout"), 0, "timeout must be a number"),
    (("local", "host"), "https://ollama.example.org", "local.host must be http://127.0.0.1"),
])
def test_from_config_refuses(path, value, words):
    with pytest.raises(PipelineError) as e:
        Settings.from_config(_with(path, value))
    assert e.value.code == "E_CONFIG" and words in e.value.message
    assert "sk-x" not in e.value.message and "evil" not in e.value.message


@pytest.mark.parametrize("url", ["https://api.groq.com/openai/v1", "http://127.0.0.1:8787/v1", "http://localhost:8080/v1"])
def test_from_config_accepts_https_and_local_openai_servers(url):
    assert Settings.from_config(_with(("remote", "openrouter", "base_url"), url)).remote["openrouter"].base_url == url


def test_from_config_defaults_optional_parts():
    s = Settings.from_config({"pllm": {"primary": {"backend": "local", "model": "m"}},
                              "qllm": {"primary": {"backend": "local", "model": "m"}}})
    assert s.pllm.fallback is None and s.pllm.on_fail == "off" and s.remote == {} and s.default_payer is None


# ---- Tor for model calls (policy engine D185, pipeline D94) -------------------------

def test_proxy_is_off_unless_the_wallet_sends_one():
    assert Settings.from_config(GOOD).proxy is None


@pytest.mark.regression("pipeline D94")
def test_zkapi_config_rejects_tor_proxy():
    cfg = _with(("proxy",), "socks5h://127.0.0.1:9050")
    cfg["inference"] = {"mode": "zkapi", "proxy_socket": "/tmp/wallet.sock"}
    with pytest.raises(PipelineError, match="proxy is only available in normal inference mode"):
        Settings.from_config(cfg)


@pytest.mark.parametrize("proxy", ["socks5h://127.0.0.1:9050", "socks5h://localhost:9150", "socks5h://[::1]:9050"])
def test_from_config_accepts_a_local_tor_proxy(proxy):
    assert Settings.from_config(_with(("proxy",), proxy)).proxy == proxy


@pytest.mark.parametrize("proxy", [
    "socks5://127.0.0.1:9050",          # names would resolve outside Tor
    "http://127.0.0.1:9050",
    "socks5h://tor.evil.example:9050",  # never a remote proxy
    "socks5h://127.0.0.1",              # a port is required
    "socks5h://u:p@127.0.0.1:9050",
    "socks5h://127.0.0.1:9050/x",
    9050,
])
def test_from_config_refuses_any_other_proxy(proxy):
    with pytest.raises(PipelineError) as e:
        Settings.from_config(_with(("proxy",), proxy))
    assert e.value.code == "E_CONFIG" and "proxy must be socks5h://" in e.value.message
    assert "evil" not in e.value.message


def test_remote_calls_go_through_the_proxy_and_local_ones_never():
    s = Settings.from_config(_with(("proxy",), "socks5h://127.0.0.1:9050"))
    ref = ModelRef("remote", "m", "openrouter")
    llm = models._remote(s, ref, "pllm", SCHEMA, 5)
    assert llm.http_client is not None and llm.http_async_client is not None
    # httpx mounts the proxy per scheme: every route must go through a SOCKS pool.
    mounts = [t for t in llm.http_client._mounts.values() if t is not None]
    assert mounts and all(type(t._pool).__name__ == "SOCKSProxy" for t in mounts)
    direct = models._remote(Settings.from_config(GOOD), ref, "pllm", SCHEMA, 5)
    assert direct.http_client is None
    # An OpenAI-compatible server on this machine stays direct: Tor can't reach it anyway.
    local_server = _with(("remote", "openrouter", "base_url"), "http://127.0.0.1:8787/v1")
    local_server["proxy"] = "socks5h://127.0.0.1:9050"
    assert models._remote(Settings.from_config(local_server), ref, "pllm", SCHEMA, 5).http_client is None


def test_an_unreachable_proxy_names_tor():
    cfg = _with(("proxy",), "socks5h://127.0.0.1:9050")
    cfg["pllm"] = {"primary": {"backend": "remote", "model": "m", "endpoint": "openrouter"}}
    remote = Recorder([ConnectionError("x")])
    g = ModelGateway(Settings.from_config(cfg), factory=lambda *args: remote)
    with pytest.raises(PipelineError) as e:
        call(g)
    assert "through Tor" in e.value.message and "F6" in e.value.message


@pytest.mark.integration
@pytest.mark.regression("policy engine D185")
def test_refused_socks_connection_never_resolves_the_remote_provider_locally(monkeypatch):
    lookups = []
    getaddrinfo = socket.getaddrinfo

    def lookup(host, *args, **kwargs):
        lookups.append(host)
        if host != "127.0.0.1":
            raise socket.gaierror("unexpected local DNS query")
        return getaddrinfo(host, *args, **kwargs)

    monkeypatch.setattr(socket, "getaddrinfo", lookup)
    monkeypatch.setenv("NO_PROXY", "*")
    with socket.socket() as unavailable:
        unavailable.bind(("127.0.0.1", 0))
        port = unavailable.getsockname()[1]
        cfg = _with(("proxy",), f"socks5h://127.0.0.1:{port}")
        cfg["remote"]["openrouter"]["base_url"] = "https://tor-routing.invalid/v1"
        cfg["pllm"] = {"primary": {"backend": "remote", "model": "m", "endpoint": "openrouter"}}
        with pytest.raises(PipelineError, match="through Tor"):
            call(ModelGateway(Settings.from_config(cfg)))
    assert lookups and set(lookups) == {"127.0.0.1"}


@pytest.mark.regression("pipeline D94")
def test_unreachable_loopback_endpoint_does_not_name_tor():
    cfg = _with(("proxy",), "socks5h://127.0.0.1:9050")
    cfg["remote"]["openrouter"]["base_url"] = "http://127.0.0.1:9000"
    cfg["pllm"] = {"primary": {"backend": "remote", "model": "m", "endpoint": "openrouter"}}
    remote = Recorder([ConnectionError("x")])
    g = ModelGateway(Settings.from_config(cfg), factory=lambda *args: remote)
    with pytest.raises(PipelineError) as error:
        call(g)
    assert "unreachable" in error.value.message
    assert "Tor" not in error.value.message


# ---- the gateway -----------------------------------------------------------------

def test_langchain_fake_model_through_gateway():
    fake = GenericFakeChatModel(messages=iter([AIMessage('Sure! ```json\n{"n": 2}\n```')]))
    r = call(gateway(local=fake))
    assert r.data == {"n": 2} and (r.backend, r.model) == ("local", "small")


def test_invalid_output_gets_one_repair_attempt():
    local = Recorder(['{"n": "two"}', '{"n": 2}'])
    assert call(gateway(local=local)).data == {"n": 2}
    assert "didn't match the schema" in local.seen[1][-1]


def test_auto_falls_back_and_names_the_model_that_answered():
    r = call(gateway(local=Recorder([ConnectionError("down")]), remote=Recorder(['{"n": 3}'])))
    assert (r.backend, r.model, r.data) == ("remote", "big", {"n": 3})


def test_repair_failure_then_fallback():
    local = Recorder(["nope", '{"n": "still no"}'])
    r = call(gateway(local=local, remote=Recorder(['{"n": 4}'])))
    assert len(local.seen) == 2 and r.backend == "remote"


def test_off_reports_the_failure_without_trying_the_fallback():
    remote = Recorder(['{"n": 1}'])
    with pytest.raises(PipelineError) as e:
        call(gateway(local=Recorder([TimeoutError()]), remote=remote, on_fail="off"))
    assert e.value.code == "E_MODEL_UNAVAILABLE" and "local:small: timed out" in e.value.message
    assert remote.seen == []


def test_no_fallback_configured_raises():
    with pytest.raises(PipelineError) as e:
        call(gateway(local=Recorder([OSError()]), fallback=None))
    assert "no fallback is set" in e.value.message


def test_both_failing_names_both():
    with pytest.raises(PipelineError) as e:
        call(gateway(local=Recorder([OSError()]), remote=Recorder(["nope", "still nope"])))
    assert "local:small: OSError" in e.value.message
    assert "fallback remote:big: output didn't match the schema" in e.value.message


class Asker:
    def __init__(self, *answers):
        self.answers, self.asked = list(answers), []

    def __call__(self, role, failed, error, fallback):
        self.asked.append((role, failed, error, fallback))
        return self.answers.pop(0)


def test_ask_once_asks_every_time():
    ask = Asker("once", "once")
    g = gateway(local=Recorder([OSError(), OSError()]), remote=Recorder(['{"n": 1}', '{"n": 2}']), ask=ask, on_fail="ask")
    assert call(g).data == {"n": 1} and call(g).data == {"n": 2}
    assert ask.asked[0] == ("pllm", {"backend": "local", "model": "small"}, "OSError",
                            {"backend": "remote", "model": "big"})
    assert len(ask.asked) == 2


def test_ask_always_sticks_as_auto_for_that_role():
    ask = Asker("always")
    g = gateway(local=Recorder([OSError(), OSError()]), remote=Recorder(['{"n": 1}', '{"n": 2}']), ask=ask, on_fail="ask")
    call(g)
    assert call(g).backend == "remote" and len(ask.asked) == 1
    assert g.on_fail == {"pllm": "auto", "qllm": "ask"}


def test_ask_never_sticks_as_off():
    ask = Asker("never")
    remote = Recorder([])
    g = gateway(local=Recorder([OSError(), OSError()]), remote=remote, ask=ask, on_fail="ask")
    for _ in range(2):
        with pytest.raises(PipelineError) as e:
            call(g)
        assert "the fallback is off" in e.value.message
    assert len(ask.asked) == 1 and remote.seen == []


def test_ask_without_anyone_to_ask_does_not_fall_back():
    with pytest.raises(PipelineError):
        call(gateway(local=Recorder([OSError()]), remote=Recorder(['{"n": 1}']), on_fail="ask"))


def test_remote_input_is_masked_and_output_unmasked():
    schema = {"type": "object", "additionalProperties": False, "required": ["who"], "properties": {"who": {"type": "string"}}}
    remote = Recorder(['{"who": "<PAYEE_1>"}'])
    g = gateway(remote=remote, primary=REMOTE, fallback=None)
    m = CloudMasker(wallet_names=["savings"], payee_names=["alice"])
    r = g.invoke_json("pllm", "KNOWN PAYEES: [\"alice\"]", [HumanMessage("pay alice from savings, a@b.io")], schema, masker=m)
    sent = json.dumps(remote.seen)
    assert "alice" not in sent and "savings" not in sent and "a@b.io" not in sent
    assert r.data == {"who": "alice"}


def test_remote_without_a_masker_still_masks_pii():
    remote = Recorder(['{"n": 1}'])
    gateway(remote=remote, primary=REMOTE, fallback=None).invoke_json("pllm", "s", [HumanMessage("mail a@b.io")], SCHEMA)
    assert "a@b.io" not in json.dumps(remote.seen)


def test_local_input_is_not_masked():
    local = Recorder(['{"n": 1}'])
    m = CloudMasker(payee_names=["alice"])
    gateway(local=local).invoke_json("pllm", "s", [HumanMessage("pay alice")], SCHEMA, masker=m)
    assert "pay alice" in local.seen[0]


def test_cloud_allowed_false_keeps_the_call_off_remote_models():
    remote = Recorder(['{"n": 1}'])
    with pytest.raises(PipelineError) as e:
        call(gateway(remote=remote, primary=REMOTE, fallback=LOCAL, local=Recorder([OSError()])), cloud_allowed=False)
    assert "remote models aren't allowed" in e.value.message and remote.seen == []


def test_per_role_local_check(monkeypatch):
    asked = []
    monkeypatch.setattr(models.config, "ollama_has", lambda host, model: asked.append(model) or model == "small")
    s = Settings(pllm=RoleModels(LOCAL), qllm=RoleModels(ModelRef("local", "missing")))
    g = ModelGateway(s, factory=lambda ref, role, schema, timeout: Recorder(['{"n": 1}']))
    assert call(g, "pllm").data == {"n": 1}     # a missing Q-LLM model doesn't block the P-LLM
    with pytest.raises(PipelineError) as e:
        call(g, "qllm")
    assert "Ollama isn't running or missing isn't pulled" in e.value.message
    assert asked == ["small", "missing"]


def test_ollama_has_checks_one_model_and_caches():
    assert not ollama_has("http://127.0.0.1:9", "qwen2.5:7b-instruct", timeout=0.2)
    assert config.OLLAMA_CACHE[("http://127.0.0.1:9", "qwen2.5:7b-instruct")][1] is False


@pytest.mark.regression("pipeline D115")
@pytest.mark.parametrize("role, thinks, want", [
    ("qllm", True, False),    # a thinking model reads with thinking off
    ("qllm", False, None),    # a model that can't think gets no flag at all
    ("pllm", True, None),     # the planner keeps the model's default
])
def test_local_qllm_runs_with_thinking_off(monkeypatch, role, thinks, want):
    asked = []
    monkeypatch.setattr(models.config, "ollama_thinks", lambda host, model: asked.append(model) or thinks)
    chat = models._local(Settings(), ModelRef("local", "qwen3.5:4b"), role, SCHEMA, 5)
    assert chat.reasoning is want
    assert asked == (["qwen3.5:4b"] if role == "qllm" else [])


@pytest.mark.parametrize("body, want", [
    (b'{"capabilities": ["completion", "thinking"]}', True),
    (b'{"capabilities": ["completion"]}', False),
    (b'{}', False),
    (b'not json', False),
])
def test_ollama_thinks_reads_the_capabilities(monkeypatch, body, want):
    class Resp:
        def __enter__(self): return self
        def __exit__(self, *a): return False
        def read(self, n): return body
    sent = []
    monkeypatch.setattr("urllib.request.urlopen", lambda req, timeout: sent.append(json.loads(req.data)) or Resp())
    config.OLLAMA_CACHE.clear()
    assert config.ollama_thinks("http://127.0.0.1:11434", "qwen3.5:4b") is want
    assert sent == [{"model": "qwen3.5:4b"}]


def test_ollama_thinks_is_false_when_ollama_is_down():
    config.OLLAMA_CACHE.clear()
    assert config.ollama_thinks("http://127.0.0.1:9", "qwen3.5:4b", timeout=0.2) is False


# ---- ping ------------------------------------------------------------------------

class Leaky(Exception):
    status_code = 401

    def __str__(self):
        return "Incorrect API key provided: sk-supe****cret at https://openrouter.ai/api/v1?x=1"


def test_ping_success():
    g = gateway(local=Recorder(['{"ok": true}']))
    assert g.ping("pllm", "primary") == {"ok": True, "backend": "local", "model": "small", "message": "local:small answered"}


@pytest.mark.parametrize("exc,words", [(Leaky(), "key was refused (HTTP 401)"), (TimeoutError(), "timed out"),
                                       (ConnectionError("http://h?k=v"), "unreachable")])
def test_ping_failure_message_is_safe(exc, words):
    p = gateway(remote=Recorder([exc])).ping("pllm", "fallback")
    assert not p["ok"] and (p["backend"], p["model"]) == ("remote", "big") and words in p["message"]
    assert "sk-" not in p["message"] and "http" not in p["message"]


def test_ping_bad_json_and_missing_fallback():
    assert not gateway(local=Recorder(["pong"])).ping("pllm", "primary")["ok"]
    p = gateway(fallback=None).ping("qllm", "fallback")
    assert p == {"ok": False, "backend": "", "model": "", "message": "no fallback model is set for qllm"}


def test_ping_sends_no_user_data_and_a_short_timeout():
    seen = {}
    rec = Recorder(['{"ok": true}'])

    def factory(ref, role, schema, timeout):
        seen["timeout"] = timeout
        return rec

    ModelGateway(settings(), factory=factory).ping("pllm", "primary")
    assert seen["timeout"] <= models.PING_TIMEOUT and rec.seen == [['Reply with exactly {"ok": true}', "ping"]]


# ---- the real factory ------------------------------------------------------------

def test_default_factory_builds_both_kinds():
    s = Settings.from_config(_with(("remote", "groq"), {"base_url": "https://api.groq.com/openai/v1"}))
    make = models.default_factory(s)
    local = make(s.pllm.primary, "qllm", SCHEMA, 5)
    assert type(local).__name__ == "ChatOllama" and local.base_url == "http://127.0.0.1:11434" and local.num_ctx == 16384
    orr = make(s.pllm.fallback, "pllm", SCHEMA, 5)
    assert orr.extra_body == {"provider": {"data_collection": "deny"}}
    assert orr.openai_api_key.get_secret_value() == "sk-supersecret"
    groq = make(ModelRef("remote", "m", "groq"), "pllm", SCHEMA, 5)
    assert type(groq).__name__ == "ChatOpenAI" and not groq.extra_body


@pytest.mark.regression("pipeline D60")
def test_local_pllm_gets_its_context_and_a_grammar_safe_schema():
    """D60: llama.cpp refuses `char{0,6000}`, and the P-LLM's prompt doesn't fit Ollama's default 4096."""
    bounded = {"type": "object", "properties": {
        "script": {"type": "string", "maxLength": 6000, "minLength": 1},
        "xs": {"type": "array", "minItems": 1, "maxItems": 3, "items": {"type": "string", "enum": ["a"]}}},
        "required": ["script"], "additionalProperties": False}
    s = Settings.from_config(_with(("remote", "groq"), {"base_url": "https://api.groq.com/openai/v1"}))
    local = models.default_factory(s)(s.pllm.primary, "pllm", bounded, 5)
    assert local.num_ctx == 16384
    assert local.format == {"type": "object", "properties": {
        "script": {"type": "string"},
        "xs": {"type": "array", "items": {"type": "string", "enum": ["a"]}}},
        "required": ["script"], "additionalProperties": False}
    assert bounded["properties"]["script"]["maxLength"] == 6000      # the caller's schema is untouched


# ---- misc ------------------------------------------------------------------------

@pytest.mark.parametrize("text,obj", [
    ('{"a": 1}', {"a": 1}),
    ('noise {"a": {"b": "}"}} trailing', {"a": {"b": "}"}}),
    ("```json\n{\"a\": [1, 2]}\n```", {"a": [1, 2]}),
    ("no json here", None),
    ("[1, 2]", None),
])
def test_extract_object(text, obj):
    assert extract_object(text) == obj


JSON = st.recursive(st.none() | st.booleans() | st.integers() | st.floats(allow_nan=False, allow_infinity=False)
                    | st.text(), lambda inner: st.lists(inner, max_size=4) | st.dictionaries(st.text(max_size=8), inner,
                                                                                            max_size=4), max_leaves=12)


@hsettings(max_examples=300, deadline=1000)
@given(st.text())
def test_property_extract_object_never_raises_on_model_text(text):
    out = extract_object(text)
    assert out is None or isinstance(out, dict)


@hsettings(max_examples=200, deadline=1000)
@given(st.dictionaries(st.text(max_size=8), JSON, max_size=5), st.text().filter(lambda t: "{" not in t), st.text())
def test_property_extract_object_finds_a_json_object_in_any_prose(obj, before, after):
    assert extract_object(before + json.dumps(obj) + after) == obj


@pytest.mark.regression("pipeline I59")
def test_extract_object_treats_too_deep_nesting_as_no_object(monkeypatch):
    # Whether json hits RecursionError depends on the machine's stack, so force it to pin the fix.
    def too_deep(_text):
        raise RecursionError
    monkeypatch.setattr(jsonparse.json, "loads", too_deep)
    assert extract_object('{"a": 1}') is None
    monkeypatch.undo()
    out = extract_object('{"a":' + "[" * 100_000 + "]" * 100_000 + "}")  # never raises, parsed or not
    assert out is None or isinstance(out, dict)


def test_tracing_is_forced_off():
    assert os.environ.get("LANGSMITH_TRACING") == "false"
    assert "LANGSMITH_API_KEY" not in os.environ


@pytest.mark.regression("pipeline D91")
def test_from_env_cloud_opt_in_defaults_to_remote_planner_only(monkeypatch):
    monkeypatch.delenv("PIPELINE_BACKENDS", raising=False)
    monkeypatch.delenv("PIPELINE_CLOUD_ROLES", raising=False)
    monkeypatch.setenv("PIPELINE_ALLOW_CLOUD", "1")
    monkeypatch.setenv("OPENROUTER_API_KEY", "k")

    settings = Settings.from_env(env_file=None)

    assert settings.pllm.primary.backend == "remote"
    assert settings.pllm.primary.endpoint == "openrouter"
    assert settings.pllm.fallback is not None
    assert settings.pllm.fallback.backend == "local"
    assert settings.qllm.primary.backend == "local"
    assert settings.qllm.fallback is None


def test_settings_from_env(monkeypatch):
    for k, v in {"PIPELINE_BACKENDS": "cloud,local", "PIPELINE_ALLOW_CLOUD": "1", "OPENROUTER_API_KEY": " k ",
                 "OPENROUTER_MODEL_QLLM": "q-big", "PIPELINE_CLOUD_ROLES": "qllm", "PLLM_MODEL": "p-small",
                 "PIPELINE_DEFAULT_PAYER": "Savings", "PIPELINE_NETWORK": "anvil",
                 "POLICY_ENGINE_SOCKET": "/tmp/e.sock"}.items():
        monkeypatch.setenv(k, v)
    s = Settings.from_env(env_file=None)
    assert s.qllm == RoleModels(ModelRef("remote", "q-big", "openrouter"), ModelRef("local", "p-small"), "auto")
    assert s.pllm == RoleModels(ModelRef("local", "p-small"), None, "auto")   # pllm isn't in the cloud roles
    assert s.remote["openrouter"].key.get_secret_value() == "k"
    assert s.default_payer == "savings" and s.network == "anvil" and s.engine_socket == "/tmp/e.sock"


def test_from_env_without_cloud_consent_is_local_only(monkeypatch):
    monkeypatch.setenv("PIPELINE_BACKENDS", "cloud")
    monkeypatch.setenv("OPENROUTER_API_KEY", "k")
    monkeypatch.delenv("PIPELINE_ALLOW_CLOUD", raising=False)
    s = Settings.from_env(env_file=None)
    assert s.pllm.primary.backend == "local" and s.remote == {}


@pytest.mark.parametrize("bad", [{"network": "mainnet"}, {"injection_level": "x"},
                                 {"pllm": RoleModels(ModelRef("gpu", "m"))},
                                 {"pllm": RoleModels(REMOTE)}])
def test_settings_validation(bad):
    with pytest.raises(PipelineError):
        Settings(**bad)


def test_disable_tracing_respects_opt_in(monkeypatch):
    monkeypatch.setenv("PIPELINE_ALLOW_TRACING", "1")
    monkeypatch.setenv("LANGSMITH_TRACING", "true")
    config.disable_tracing()
    assert os.environ["LANGSMITH_TRACING"] == "true"
