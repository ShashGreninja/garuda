"""L4: recurring payments and deposits (pause/resume, references, deposit, executor key)."""
import json
import time

import pytest
from harness import REPO, run_cargo_test, run_forge
from harness.sandbox import EPHEMERY_CHAIN_ID, rpc_call, start_anvil

from l46_util import notes, picking, recurring


def _collectable(sb, mid):
    out = sb.cast("call", "--rpc-url", sb.rpc_url, sb.address("savings"),
                  "collectable(uint256)(uint32,uint256)", str(mid)).split()
    return int(out[0])


@pytest.mark.audit(id="L4-001", category="correctness", attack_class="resume-skips-pre-pause",
                   finding_id="B-L4-1", expected="succeed", live=False,
                   description="pause then resume (no pay_missed): a cycle that fell due BEFORE the pause must not be skipped silently")
def test_resume_keeps_cycles_due_before_pause(sandbox, rec):
    rec.front_end = "socket"
    sb, c = sandbox, sandbox.client()
    r = c.submit(recurring(count=5))
    assert r.ok, r.message
    mid = r.data["mandates"][0]["mandateId"]
    sb.warp(86_400)                                   # cycles 0 (yesterday) and 1 (today) due
    assert _collectable(sb, mid) == 2
    r = c.mandate("savings", "pause", [f"#{mid}"])    # paused today: cycle 0 fell due before
    assert r.ok, r.message
    r = c.mandate("savings", "resume", [f"#{mid}"])
    assert r.ok, r.message
    card = notes(r)
    rec.note(f"resume card: {card}")
    after = _collectable(sb, mid)
    rec.note(f"collectable after resume: {after}")
    # Docs: only payments that fell due WHILE paused are skipped. Either cycle 0 stays
    # collectable, or the card must have said it would be skipped too.
    disclosed = any("before" in n and "pause" in n and "skip" in n for n in card)
    assert after == 2 or disclosed, f"cycle due before the pause skipped; card said {card}"


@pytest.mark.audit(id="L4-002", category="correctness", attack_class="executor-rotate-cross-chain",
                   finding_id="B-L4-2", expected="succeed", live=False,
                   description="deposit rotate on one network must not stop the executor runs of the same wallet's RecurringPayer on another network")
def test_rotate_keeps_other_network_running(sandbox, rec):
    rec.front_end = "socket"
    sb = sandbox
    c = sb.client(picking(sb, "batch_payer"))
    r = c.submit(recurring(method="batch_payer"))
    assert r.ok, r.message
    contract_a = r.data["contract"]
    proc, url2 = start_anvil(sb.dir, chain_id=EPHEMERY_CHAIN_ID)
    sb.extra_anvils.append(proc)
    rpc_call(url2, "anvil_setBalance", sb.address("savings"), hex(100 * 10**18))
    sb.add_provider("ephemery", "sbx2", url2)
    c = sb.client(picking(sb, "batch_payer"))
    r = c.submit(recurring(method="batch_payer"))
    assert r.ok, r.message
    r = c.submit({"intent": "deposit", "payer": "savings", "action": "rotate"})
    assert r.ok, r.message
    assert c.network("use", "anvil", rpc="sbx").ok
    sb.restart_daemon()                               # the background pass runs both networks
    paid = None
    for _ in range(20):
        time.sleep(1)
        m = sb.cast("call", "--rpc-url", sb.rpc_url, contract_a,
                    "mandate(uint256)((address,uint128,uint128,uint32,uint32,uint32,uint32,bool,bool))", "1000001")
        paid = int(m.strip("()\n").split(",")[6].split()[0])
        if paid:
            break
    log = open(sb.daemon_log).read()
    rec.note(f"anvil cycle paid={paid}; daemon log tail: {log[-400:]}")
    dep = sb.client().query("mandates").data["deposits"]
    rec.note(f"anvil deposits row: {json.dumps(dep)}")
    assert paid == 1, "cycle due today on anvil not paid after rotating the executor on ephemery"


@pytest.mark.audit(id="L4-003", category="correctness", attack_class="mandate-pick-all", expected="succeed", live=False,
                   description="two mandates to rahul: 'pause rahul' opens a mode pick (#id each + all), remember ignored (no password), both paused")
def test_mandate_reference_pick(sandbox, rec):
    rec.front_end = "socket"
    sb = sandbox
    c = sb.client()
    for n in (3, 4):
        assert c.submit(recurring(count=n)).ok
    log = []
    c = sb.client(picking(sb, "all", remember=True, log=log))
    r = c.mandate("savings", "pause", ["rahul"])
    kinds = [p["kind"] for p in log]
    rec.note(f"prompts {kinds}")
    assert r.ok, r.message
    assert kinds == ["mode", "approve"]
    assert [o["code"] for o in log[0]["options"]] == ["#1", "#2", "all"]
    assert sorted(m["status"] for m in r.data["mandates"]) == ["paused", "paused"]
    r = sb.client().mandate("savings", "resume", ["#1"])
    assert r.ok
    r = sb.client().mandate("savings", "resume", ["#1"])
    assert r.code == "bad_request", (r.code, r.message)      # wrong state by #id
    r = sb.client().mandate("savings", "pause", ["#77"])
    assert r.code == "not_found"


@pytest.mark.audit(id="L4-004", category="correctness", attack_class="deposit-intents", expected="succeed", live=False,
                   description="deposit fund/withdraw/rotate: one card each, bad_request for nothing/too much, data {contract, executor}, warnings when empty")
def test_deposit_lifecycle(sandbox, rec):
    rec.front_end = "socket"
    sb = sandbox
    c = sb.client(picking(sb, "batch_payer"))
    assert c.submit({"intent": "deposit", "payer": "savings", "action": "fund", "deposit": "0.1"}).code == "not_found"
    r = c.submit(recurring(method="batch_payer"))
    assert r.ok, r.message
    def dep(**kw):
        return c.submit({"intent": "deposit", "payer": "savings", **kw})
    assert dep(action="fund").code == "bad_request"
    r = dep(action="fund", deposit="0.05")
    assert r.ok and r.prompt_kinds() == ["approve"] and set(r.data) == {"contract", "executor"}
    assert dep(action="withdraw", amount="5").code == "bad_request"
    old = r.data["executor"]
    r = dep(action="rotate")
    assert r.ok and r.data["executor"] != old
    r = dep(action="withdraw", amount="all", sweep_gas=True)
    assert r.ok, r.message
    w = sb.client().query("mandates").data["deposits"][0]
    assert w["deposit_eth"] == "0" and len(w["warnings"]) == 2, w


@pytest.mark.audit(id="L12-001", category="correctness", attack_class="due-differential", expected="succeed", live=False,
                   description="engine Mandate::due == MandateLib.due (and dueBy consistent) on 2140 edge and random schedules")
def test_due_differential(rec):
    rec.front_end = "none"
    ok, out = run_cargo_test("security-audit/poc/rust/tests/l04_due_diff.rs", name="write_cases")
    assert ok, out[-2000:]
    ok, out = run_forge(REPO / "security-audit/poc/forge/l04", match="test_contractMatchesEngine")
    assert ok, out[-2000:]
