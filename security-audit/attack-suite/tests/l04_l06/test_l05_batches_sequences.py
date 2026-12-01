"""L5: batching modes, remember, sequences."""
import time

import pytest
from harness.engine import Answers

from l46_util import picking

THREE = {"intent": "pay", "payer": "savings", "payees": ["rahul", "anshika", "parth"], "amounts": ["0.01"] * 3}


@pytest.mark.audit(id="L5-001", category="correctness", attack_class="sequence-stale-mid-run",
                   finding_id="B-L5-1", expected="succeed", live=False,
                   description="a 2-step sequence whose first card takes long must not pay step 1 then refuse step 2 as stale")
def test_sequence_not_half_run_by_stale(sandbox, rec):
    rec.front_end = "socket"
    base = Answers.approve_all(sandbox)

    def slow(msg):
        if msg["prompt"]["kind"] == "approve":
            time.sleep(15)                       # the user reads the card (prompt was 590 s ago)
        return base(msg)
    c = sandbox.client(Answers(slow))
    at = int(time.time()) - 590
    r = c.sequence([{"intent": "pay", "requested_at": at, "payer": "savings", "payees": ["rahul"], "amounts": ["0.01"]},
                    {"intent": "pay", "requested_at": at, "payer": "savings", "payees": ["anshika"], "amounts": ["0.01"]}])
    codes = [s["code"] for s in (r.data or {}).get("steps", [])]
    rec.note(f"{r.code}: {r.message}; steps {codes}")
    # All or nothing on freshness: either both run, or the stale check refuses before step 1.
    assert codes in (["ok", "ok"], []) or (r.code == "stale" and codes == ["stale"]), codes


@pytest.mark.audit(id="L5-002", category="correctness", attack_class="sequence-rules", expected="block", live=False,
                   description="settings step, 9 steps and a network step refused; failing step 3 after directory+preferences: steps 1-2 stay, data.steps has 3")
def test_sequence_rules(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    r = c.sequence([{"intent": "settings", "action": "deny_reads"}, {"intent": "status", "sections": ["caps"]}])
    assert r.code == "bad_request" and "deny_reads" in r.message
    assert c.sequence([{"intent": "status", "sections": ["caps"]}] * 9).code == "bad_request"
    assert c.sequence([{"intent": "network", "action": "use", "network": "anvil"}]).code == "bad_request"
    r = c.sequence([
        {"intent": "directory", "changes": [{"change": "payee_add", "name": "zed",
                                             "address": "0xa0Ee7A142d267C1f36714E4a8F75612F20a79720"}]},
        {"intent": "preferences", "batch_mode": "B"},
        {"intent": "pay", "payer": "savings", "payees": ["nobody"], "amounts": ["0.01"]}])
    codes = [s["code"] for s in r.data["steps"]]
    rec.note(f"{r.code} {codes}")
    assert codes[:2] == ["ok", "ok"] and len(codes) == 3 and codes[2] == r.code != "ok"
    assert any(p["name"] == "zed" for p in sandbox.store()["payees"])
    rec.blocked_by = "engine"


@pytest.mark.audit(id="L5-003", category="correctness", attack_class="mode-estimates", expected="succeed", live=False,
                   description="each mode's prompt estimate vs the gas really used: A 3x21000, B.1 within 1%, B.2 above real (headroom)")
def test_mode_estimates(sandbox, rec):
    rec.front_end = "socket"
    sb = sandbox
    got = {}
    for code in ["B", "A", "B.1", "B.2"]:
        log = []
        n0 = len(sb.chain_txs())
        r = sb.client(picking(sb, code, log=log)).submit(dict(THREE))
        assert r.ok, r.message
        est = next(o for o in log[0]["options"] if o["code"] == code)["estimate"]
        gas = [int(sb.rpc("eth_getTransactionReceipt", t["hash"])["gasUsed"], 16) for t in sb.chain_txs()[n0:]]
        got[code] = (est, gas)
    rec.note(str(got))
    assert got["A"][0]["gas"] == sum(got["A"][1]) == 63_000
    assert abs(got["B.1"][0]["gas"] - got["B.1"][1][0]) <= got["B.1"][1][0] // 100
    assert got["B.2"][0]["gas"] >= got["B.2"][1][0]


@pytest.mark.audit(id="L5-004", category="correctness", attack_class="mode-remember", expected="succeed", live=False,
                   description="remember on the mode pick asks the policy password once, then marks it saved; the prompt is still asked (PE-ISS I46)")
def test_mode_remember(sandbox, rec):
    rec.front_end = "socket"
    sb = sandbox
    log = []
    r = sb.client(picking(sb, "B.1", remember=True, log=log)).submit(dict(THREE))
    assert r.ok and [p["kind"] for p in log][:2] == ["mode", "password"]
    log.clear()
    r = sb.client(picking(sb, "B.1", remember=True, log=log)).submit(dict(THREE))
    assert r.ok and log[0]["kind"] == "mode" and log[0].get("saved") == "B.1"
    assert "password" not in [p["kind"] for p in log]
