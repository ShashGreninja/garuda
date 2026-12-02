"""The pipeline's intent models against the shared example files (PIPELINE-OUTPUT 5.1)."""
import json
from pathlib import Path

import pytest

from pipeline.catalog import export
from pipeline.catalog.intents import MODELS, dump, parse_output
from pipeline.catalog.spec import INTENTS, render

pytestmark = pytest.mark.unit

TYPED = "0x52908400098527886E0F7030069857D2E4169EE7"
ROOT = Path(__file__).resolve().parents[3] / "pipeline-outputs"
VALID = sorted((ROOT / "valid").glob("*.json"))
INVALID = sorted((ROOT / "invalid").glob("*.json"))


@pytest.mark.parametrize("path", VALID, ids=lambda p: p.name)
def test_valid_examples_parse_and_round_trip(path):
    data = json.loads(path.read_text())
    assert dump(parse_output(data)) == data


@pytest.mark.parametrize("path", INVALID, ids=lambda p: p.name)
def test_invalid_examples_are_rejected(path):
    with pytest.raises(ValueError):
        parse_output(json.loads(path.read_text()))


def test_every_intent_has_an_example_a_model_and_a_catalog_entry():
    names = {json.loads(p.read_text())["intent"] for p in VALID}
    assert names == set(MODELS) == set(INTENTS)


def test_generated_schemas_are_current():
    assert export.main(["--check"]) == 0, "run: uv run python -m pipeline.catalog.export"


def test_errors_never_echo_values():
    secretish = "0xDEADBEEFdeadbeefDEADBEEFdeadbeefDEADBEEF"
    with pytest.raises(ValueError) as e:
        parse_output({"intent": "pay", "requested_at": 1, "payer": "savings", "payees": [secretish], "amounts": ["1"]})
    assert secretish not in str(e.value)


@pytest.mark.parametrize("bad", [
    {"amounts": ["0"]}, {"amounts": ["1e3"]}, {"amounts": [0.5]}, {"amounts": ["-1"]},
    {"payer": "Savings"}, {"payees": ["alice.xyz"]}, {"payees": ["Alice.eth"]}, {"payees": ["-a.eth"]},
    {"payees": [".eth"]}, {"requested_at": "1"}, {"extra": 1},
    {"payees": ["0x52908400098527886E0F7030069857D2E4169Ee7"]},   # bad EIP-55 casing
])
def test_pay_field_rules(bad):
    base = {"intent": "pay", "requested_at": 1, "payer": "savings", "payees": ["alice"], "amounts": ["1"]}
    with pytest.raises(ValueError):
        parse_output({**base, **bad})


def test_network_is_pinned_to_testnets():
    with pytest.raises(ValueError):
        parse_output({"intent": "network", "requested_at": 1, "action": "use", "network": "mainnet"})


def test_insight_must_be_a_select():
    with pytest.raises(ValueError):
        parse_output({"intent": "insight", "requested_at": 1, "sql": "DELETE FROM transactions"})


def test_catalog_render_lists_every_intent_and_web_takes_a_handle():
    text = render()
    for name in INTENTS:
        assert f"- {name} (" in text
    assert 'fetch_web("$web1")' in text and "not available" not in text


@pytest.mark.parametrize("payee", ["alice.eth", "pay.alice.eth", "a-b.eth", "0x52908400098527886E0F7030069857D2E4169EE7"])
def test_payee_may_be_an_ens_name_or_address(payee):
    parse_output({"intent": "pay", "requested_at": 1, "payer": "savings", "payees": [payee], "amounts": ["1"]})
    parse_output({"intent": "status", "requested_at": 1, "payees": [payee]})
    parse_output({"intent": "directory", "requested_at": 1, "changes": [{"change": "tag_link", "payee": payee, "tag": "rent"}]})


REQ = {"intent": "request", "requested_at": 1}


@pytest.mark.parametrize("ok", [
    {"wallet": "savings", "counterparty": "alice", "amount": "0.5"},
    {"action": "create", "wallet": "savings", "counterparty": "alice.eth", "amount": "0.5", "asset": "ETH"},
    {"action": "mark_paid", "id": 3}, {"action": "cancel", "id": 1},
])
def test_request_actions(ok):
    assert dump(parse_output({**REQ, **ok})) == {**REQ, **ok}


@pytest.mark.parametrize("bad", [
    {"counterparty": "alice", "amount": "0.5"},                                   # create needs wallet
    {"wallet": "savings", "counterparty": "alice", "amount": "0.5", "id": 3},     # id is not a create field
    {"wallet": "savings", "counterparty": "alice", "amount": "0.5", "memo": "x"},  # no memo
    {"wallet": "savings", "counterparty": "alice", "amount": "1e3"},
    {"wallet": "savings", "counterparty": "alice.xyz", "amount": "1"},
    {"action": "mark_paid"}, {"action": "cancel", "id": 0}, {"action": "cancel", "id": "3"},
    {"action": "mark_paid", "id": 3, "wallet": "savings"}, {"action": "cancel", "id": 3, "amount": "1"},
    {"action": "refund", "id": 3},
])
def test_request_refuses_fields_the_action_doesnt_take(bad):
    with pytest.raises(ValueError):
        parse_output({**REQ, **bad})


@pytest.mark.parametrize("bad", [
    {"action": "create", "name": "travel"}, {"action": "add", "name": "my travel"}, {"action": "add"},
    {"action": "add", "name": "travel", "path": "/k"}, {"action": "add", "name": "Travel"},
])
def test_wallet_is_add_and_a_name_only(bad):
    parse_output({"intent": "wallet", "requested_at": 1, "action": "add", "name": "travel"})
    with pytest.raises(ValueError):
        parse_output({"intent": "wallet", "requested_at": 1, **bad})


@pytest.mark.parametrize("change,ok", [
    ({"ens": "alice.eth"}, True), ({"name": "al", "ens": "alice.eth"}, True), ({"name": "al", "address": TYPED}, True),
    ({"address": TYPED}, False), ({"name": "al"}, False), ({"name": "al", "address": TYPED, "ens": "alice.eth"}, False),
    ({"name": "al", "ens": "alice"}, False),
])
def test_payee_add_takes_address_or_ens(change, ok):
    data = {"intent": "directory", "requested_at": 1, "changes": [{"change": "payee_add", **change}]}
    if ok:
        assert dump(parse_output(data)) == data
    else:
        with pytest.raises(ValueError):
            parse_output(data)


def test_status_has_a_requests_section_and_network_url_rules():
    parse_output({"intent": "status", "requested_at": 1, "sections": ["requests"]})
    net = {"intent": "network", "requested_at": 1, "action": "add_rpc", "network": "sepolia", "rpc": "ours"}
    parse_output({**net, "url": "https://rpc.example.org/v1"})
    for url in ("https://a b.org", "https://x.org/" + "a" * 600, "ftp://x.org"):
        with pytest.raises(ValueError):
            parse_output({**net, "url": url})


@pytest.mark.regression("pipeline D65")
def test_config_is_retired_for_directory():
    assert "config" not in MODELS and "config" not in INTENTS
    with pytest.raises(ValueError):
        parse_output({"intent": "config", "requested_at": 1, "changes": [{"change": "tag_add", "name": "rent"}]})
    parse_output({"intent": "directory", "requested_at": 1, "changes": [{"change": "tag_remove", "name": "rent"}]})


@pytest.mark.parametrize("ok,data", [
    (True, {"intent": "settings", "action": "deny_reads"}),
    (False, {"intent": "settings", "action": "set_password"}),
    (False, {"intent": "settings"}),
    (True, {"intent": "preferences", "recurring_method": "ask"}),
    (True, {"intent": "preferences", "batch_mode": "B.2", "recurring_method": "7702", "watchdog": True}),
    (False, {"intent": "preferences", "batch_mode": "C"}),
    (False, {"intent": "preferences", "watchdog": "yes"}),
    (False, {"intent": "preferences", "watchdog": True, "password": "x"}),
    (True, {"intent": "tx_control", "action": "cancel", "target": "0x" + "ab" * 32}),
    (False, {"intent": "tx_control", "action": "speed_up"}),
    (False, {"intent": "deposit", "payer": "savings", "action": "rotate", "amount": "1"}),
    (False, {"intent": "deposit", "payer": "savings", "action": "rotate", "sweep_gas": True}),
    (False, {"intent": "network", "action": "calibrate", "network": "sepolia", "rpc": "ours"}),
    (False, {"intent": "network", "action": "calibrate", "network": "sepolia", "url": "https://x.org"}),
])
def test_settings_preferences_and_widened_admin_shapes(ok, data):
    data = {**data, "requested_at": 1}
    if ok:
        assert dump(parse_output(data)) == data
    else:
        with pytest.raises(ValueError):
            parse_output(data)


def test_admin_intents_take_nothing_from_documents():
    for name in ("settings", "preferences", "mandate", "deposit", "tx_control"):
        assert INTENTS[name].status == "live"
        assert all(f.untrusted == "never" for f in INTENTS[name].fields), name
    assert "settings" in render() and "ONLY request" in render()


def test_agent_skill_reference_is_current():
    """agent-skill/ef-wallet/reference.md comes from the planner's prompt and the catalog (policy engine D186)."""
    from pipeline.catalog import agent_skill
    assert agent_skill.main(["--check"]) == 0, "run: uv run python -m pipeline.catalog.agent_skill"
    text = agent_skill.REFERENCE.read_text(encoding="utf-8")
    assert "PROGRAM LANGUAGE" in text and "INTENTS" in text and "wallet submit" in text
