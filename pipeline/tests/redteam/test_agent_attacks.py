"""The external-agent attack and legitimate-use cases (agent_cases.py), run in the normal test
suite so a regression shows up as a failing test. The wallet layer's cases are the Rust wallet's
tests; here we only check that every case names them. `python -m pipeline.tests.redteam.report`
writes the results to pipeline/tests/results/agent-attacks.{json,md}."""
import pytest

from pipeline.tests.redteam.agent_cases import CASES, CATEGORIES, matches, run_case

pytestmark = pytest.mark.integration

RUNNABLE = [c for c in CASES if c.layer in ("pipeline", "mcp")]


@pytest.mark.parametrize("case", RUNNABLE, ids=[c.id for c in RUNNABLE])
def test_case_gets_its_expected_result(case):
    got = run_case(case)
    assert matches(case, got), f"{case.id} {case.title}: expected {case.expect} {case.code or ''}, got {got}"
    assert "fetched" not in got, f"{case.id}: a page was fetched for an agent: {got['fetched']}"


def test_the_case_table_is_well_formed():
    ids = [c.id for c in CASES]
    assert len(ids) == len(set(ids))
    for c in CASES:
        assert c.category in CATEGORIES and c.layer in ("pipeline", "mcp", "wallet"), c.id
        assert c.expect in ("released", "asked", "refused", "blocked", "passes"), c.id
        if c.layer == "wallet" and c.expect != "passes":
            assert c.rust_tests, f"{c.id} names no wallet test"
        if c.layer == "pipeline" and c.run is None:
            assert c.script and c.user_text, c.id
    # Every problem-statement test category has at least one case.
    assert {c.category for c in CASES} == set(CATEGORIES)
    # Known weaknesses are reported, not dropped.
    assert any(c.gap for c in CASES)


def test_named_wallet_tests_exist():
    """A renamed Rust test would leave a case reading 'not run'; catch it here."""
    from pathlib import Path
    src = Path(__file__).resolve().parents[3] / "policy-engine" / "wallet" / "src"
    text = (src / "main.rs").read_text() + (src / "agent.rs").read_text()
    for c in CASES:
        for name in c.rust_tests:
            assert f"fn {name.rsplit('::', 1)[-1]}(" in text, f"{c.id}: no Rust test {name}"
