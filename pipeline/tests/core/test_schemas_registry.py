import json

import pytest

from pipeline.core import schemas
from pipeline.core.errors import PipelineError
from pipeline.core.registry import Registry, _load_manifest
from pipeline.tests.helpers import Scripted, settings_for_tests


@pytest.mark.parametrize("path", schemas.all_schema_files(), ids=lambda p: p.name)
def test_every_schema_file_is_a_valid_json_schema(path):
    schemas.load(schemas.relative(path))


def test_llm_schemas_are_strict_objects():
    """OpenRouter strict mode: every object lists all properties as required, no extras."""
    def walk(node):
        if isinstance(node, dict):
            if node.get("type") == "object" and "properties" in node:
                assert node.get("additionalProperties") is False
                assert set(node["required"]) == set(node["properties"])
            for v in node.values():
                walk(v)
        elif isinstance(node, list):
            for v in node:
                walk(v)

    for p in schemas.all_schema_files():
        if p.name.endswith(".llm.json"):
            walk(schemas.load(schemas.relative(p)))


ENGINE = schemas.load("engine/request.schema.json")


@pytest.mark.parametrize("payload", [
    {"intent": "pay", "payer": "savings", "payees": ["alice"], "amounts": ["1.0"]},
    {"intent": "pay", "payer": "savings", "payees": ["0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"], "amounts": ["0.000000000000000001"]},
    {"intent": "pay", "payer": "my wallet", "payees": ["bob-2"], "amounts": ["2"]},
])
def test_engine_request_accepts_the_documented_contract(payload):
    assert schemas.is_valid(ENGINE, payload)


@pytest.mark.parametrize("payload", [
    {"intent": "pay", "payer": "savings", "payees": ["alice"], "amounts": ["0"]},
    {"intent": "pay", "payer": "savings", "payees": ["alice"], "amounts": ["0.0"]},
    {"intent": "pay", "payer": "savings", "payees": ["alice"], "amounts": ["-1"]},
    {"intent": "pay", "payer": "savings", "payees": ["alice"], "amounts": ["1e3"]},
    {"intent": "pay", "payer": "savings", "payees": ["alice"], "amounts": ["0.0000000000000000001"]},   # 19 decimals
    {"intent": "pay", "payer": "savings", "payees": ["0x1234"], "amounts": ["1"]},                        # malformed address
    {"intent": "pay", "payer": "savings", "payees": ["alice.eth"], "amounts": ["1"]},                     # ENS
    {"intent": "pay", "payer": "Savings", "payees": ["alice"], "amounts": ["1"]},                         # names are lowercase
    {"payer": "savings", "payee": "alice", "amount": "1", "memo": "x"},            # unknown field
    {"payer": "savings", "payee": "alice"},
])
def test_engine_request_rejects_bad_payloads(payload):
    assert not schemas.is_valid(ENGINE, payload)


def test_errors_never_echo_values():
    msgs = schemas.errors(ENGINE, {"intent": "pay", "payer": "savings", "payees": ["SECRET-ish value!"], "amounts": ["1"]})
    assert msgs and all("SECRET" not in m for m in msgs)


def test_registry_loads_enabled_utility_and_readers():
    reg = Registry.load(("eth_transfer",), gateway=Scripted(), settings=settings_for_tests())
    assert list(reg.utilities) == ["eth_transfer"]
    assert "document" in reg.readers
    assert reg.summaries()[0]["name"] == "eth_transfer"


def test_registry_rejects_unknown_utility():
    with pytest.raises(PipelineError) as e:
        Registry.load(("web_browse",), gateway=Scripted(), settings=settings_for_tests())
    assert e.value.code == "E_CONFIG"


def test_bad_manifest_is_rejected(tmp_path):
    folder = tmp_path / "broken"
    folder.mkdir()
    (folder / "manifest.json").write_text(json.dumps({
        "kind": "utility", "name": "broken", "version": 1, "summary": "does things",
        "handler": "x:Y", "effect": "value_transfer",          # value_transfer without a sink
        "max_calls_per_turn": 1, "args_schema": "a", "args_llm_schema": "b", "prompt": "p",
        "questions": "q", "untrusted_allowed": {},
    }))
    with pytest.raises(PipelineError):
        _load_manifest(folder)


def test_manifest_name_must_match_folder(tmp_path):
    folder = tmp_path / "other"
    folder.mkdir()
    (folder / "manifest.json").write_text(json.dumps({
        "kind": "reader", "name": "document", "version": 1, "summary": "reads docs",
        "handler": "x:Y", "record_schema": "r", "prompt": "p",
    }))
    with pytest.raises(PipelineError):
        _load_manifest(folder)
