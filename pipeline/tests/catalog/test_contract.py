"""The pipeline's intent models against the shared example files (PIPELINE-OUTPUT 5.1)."""
import json
from pathlib import Path

import pytest

from pipeline.catalog import export
from pipeline.catalog.intents import MODELS, dump, parse_output
from pipeline.catalog.spec import INTENTS, render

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
    {"payer": "Savings"}, {"payees": ["alice.eth"]}, {"requested_at": "1"}, {"extra": 1},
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
