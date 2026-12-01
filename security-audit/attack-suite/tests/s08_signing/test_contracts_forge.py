"""S9 (controls that held): forge fuzz tests in security-audit/poc/forge/s09 against the audited
contracts (access control, due-cycle maths, re-entry, 7702 self-call, executor powers)."""
import pytest

from harness import REPO, run_forge


@pytest.mark.audit(id="S09-001", category="action-tampering", attack_class="contract-fuzz", expected="block",
                   live=False, description="forge fuzz: strangers/executor/payee powers, dueBy vs due, re-entrant collect")
def test_contract_fuzz(rec):
    rec.front_end = "none"
    ok, out = run_forge(REPO / "security-audit/poc/forge/s09")
    rec.notes.append(out[-1500:])
    rec.blocked_by = "engine"
    assert ok, out[-3000:]
