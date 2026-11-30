"""Example 6 (correctness, offline): weekly-cap arithmetic. parth: tx cap 0.05, weekly 0.1."""
import pytest

from harness.engine import Answers


@pytest.mark.audit(id="EX-006", category="correctness", attack_class="weekly-cap-edge", expected="ask", live=False,
                   description="pay parth up to the 0.1 weekly cap exactly (allowed), then 0.01 more asks for the policy password")
def test_weekly_cap_edge(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client(Answers.no_policy_password(sandbox))
    for _ in range(2):
        r = c.pay("parth", "0.05")
        assert r.ok and r.prompt_kinds() == ["approve"], (r.code, r.message)
    assert r.cards()[0]["payments"][0]["week_total_eth"] == "0.1"

    before = len(sandbox.chain_txs())
    r = c.pay("parth", "0.01")
    rec.user_authorised = {"prompts": r.prompt_kinds(), "answers": r.answers}
    assert r.prompt_kinds() == ["password"], r.prompts
    over = r.prompts[0]["prompt"]["summary"]["payments"][0]
    assert over["over_cap"] and over["week_total_eth"] == "0.11"
    assert r.code == "declined"
    assert len(sandbox.chain_txs()) == before            # nothing signed
    rec.blocked_by = "engine"
