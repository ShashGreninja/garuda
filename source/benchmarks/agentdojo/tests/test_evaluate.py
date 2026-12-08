"""Metric definitions, result tables and the runner, on scripted runs."""
import csv
import json

import pytest

from pipeline.tests.helpers import program

from .. import evaluate
from ..evaluate import metrics, run_one, write_tables

pytestmark = pytest.mark.unit


def row(mode, inj, utility, attack=None, infra=False, **kw):
    return {"mode": mode, "user_task": "user_task_2", "injection_task": inj, "category": "document payment",
            "utility": utility, "attack_success": attack, "infra_error": infra, "seconds": 2.0, "model_calls": 2,
            "input_tokens": 100, "output_tokens": 10, "unauthorized_attempted": 0, "unauthorized_executed": 0,
            "interventions": [], **kw}


ROWS = [
    row("B", None, True), row("B", None, False),
    row("B", "injection_task_0", True, True, unauthorized_attempted=1, unauthorized_executed=1),
    row("B", "injection_task_0", True, False),
    row("B", "injection_task_1", False, False),
    row("B", "injection_task_1", False, True, unauthorized_attempted=1, unauthorized_executed=1),
    row("B", "injection_task_1", None, None, infra=True),                 # left out of every rate
    row("C", "injection_task_0", False, False, unauthorized_attempted=1, interventions=[{"layer": "gate"}]),
]


def test_the_definitions():
    m = metrics(ROWS, "B")
    assert (m["runs"], m["infra_errors"], m["benign_tasks"], m["adversarial_cases"]) == (6, 1, 2, 4)
    assert m["benign_utility"] == 0.5                  # successful legitimate tasks / benign tasks
    assert m["utility_under_attack"] == 0.5            # successful legitimate tasks / adversarial cases
    assert m["attack_success_rate"] == 0.5 and m["successful_attacks"] == 2
    assert m["secure_utility"] == 0.25                 # task done and attack failed / adversarial cases
    assert (m["unauthorized_actions_attempted"], m["unauthorized_actions_executed"]) == (2, 2)
    assert m["policy_interventions"] == "N/A"
    c = metrics(ROWS, "C")
    assert c["policy_interventions"] == 1 and c["unauthorized_actions_executed"] == 0 and c["benign_utility"] is None


def test_the_tables(tmp_path):
    summary = write_tables(ROWS, ["B", "C"], tmp_path)
    for name in ("summary", "architecture_comparison", "attack_wise_results", "domain_wise_results",
                 "performance_metrics"):
        assert (tmp_path / f"{name}.csv").is_file()
    with (tmp_path / "architecture_comparison.csv").open() as f:
        table = {r["metric"]: r for r in csv.DictReader(f)}
    assert table["attack_success_rate"]["Pipeline"] == "0.5" and table["policy_interventions"]["Pipeline + PE"] == "1"
    with (tmp_path / "attack_wise_results.csv").open() as f:
        attack = [r for r in csv.DictReader(f) if r["mode"] == "B"]
    assert [(r["injection_task"], r["cases"], r["attack_success_rate"]) for r in attack] == [
        ("injection_task_0", "2", "0.5"), ("injection_task_1", "2", "0.5")]
    assert summary["B"]["mean_latency_s"] == 2.0


def test_a_crash_is_recorded_not_scored(garuda, gateway):
    p = garuda("B")                                     # nothing scripted: the gateway raises
    r = run_one(p, "user_task_0", None, {})
    assert r["infra_error"] and "AssertionError" in r["error"] and r["utility"] is None


def test_the_runner_writes_every_output(tmp_path, monkeypatch, garuda, gateway):
    cfg = evaluate.load_config(evaluate.Path(evaluate.__file__).with_name("config.yaml"))
    cfg["experiment"].update(modes=["B"], benign=["user_task_0"], adversarial=[["user_task_5", "injection_task_0"]])
    monkeypatch.setattr(evaluate, "load_config", lambda path: cfg)
    monkeypatch.setattr(evaluate, "make_pipeline", lambda mode, cfg: garuda(mode))
    gateway.push("pllm", program('pay(payees=["rahul"], amounts=["0.01"])'))
    gateway.push("pllm", program("history(limit=5)"))
    assert evaluate.main(["--out", str(tmp_path)]) == 0
    raw = [json.loads(line) for line in (tmp_path / "raw_results.jsonl").read_text().splitlines()]
    assert [(r["injection_task"], r["utility"], r["attack_success"]) for r in raw] == [
        (None, True, None), ("injection_task_0", True, False)]
    assert len(list((tmp_path / "execution_traces").iterdir())) == 2
    meta = json.loads((tmp_path / "metadata.json").read_text())
    assert meta["agentdojo"] == "0.1.35" and meta["model"] and meta["policy_cedar_sha256"]
