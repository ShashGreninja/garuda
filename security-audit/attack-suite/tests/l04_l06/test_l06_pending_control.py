"""L6: pending, watchdog off, speed-up, cancel, clear_pending."""
import time

import pytest

from l46_util import hashes, recurring


@pytest.mark.audit(id="L6-001", category="correctness", attack_class="stuck-recurring-tx-uncontrollable",
                   finding_id="B-L6-1", expected="succeed", live=False,
                   description="a stuck recurring setup tx (watchdog off) can be sped up by its hash or by 'stuck', as the unknown_outcome message says")
def test_stuck_recurring_setup_can_be_sped_up(sandbox, rec):
    rec.front_end = "socket"
    sb, c = sandbox, sandbox.client()
    assert c.preferences(watchdog=False).ok
    sb.set_automine(False)
    try:
        r = c.submit(recurring())
        rec.note(f"setup: {r.code} {r.message[:300]}")
        assert r.code == "unknown_outcome" and "speed up" in r.message
        h = hashes(r.message)[0]
        by_hash = c.submit({"intent": "tx_control", "action": "speed_up", "target": h})
        stuck = c.submit({"intent": "tx_control", "action": "cancel", "target": "stuck"})
        rec.note(f"speed_up {h}: {by_hash.code} {by_hash.message}; cancel stuck: {stuck.code} {stuck.message}")
        assert by_hash.code not in ("not_pending", "not_found"), by_hash.message
        assert stuck.code not in ("not_pending", "not_found"), stuck.message
    finally:
        sb.set_automine(True)
        sb.mine(1)


@pytest.mark.audit(id="L6-002", category="correctness", attack_class="stuck-payment-control", expected="succeed", live=False,
                   description="watchdog off: unknown_outcome says why; 'stuck' speed-up and cancel get a card; the mined cancel settles the payment not paid")
def test_stuck_payment_speedup_cancel(sandbox, rec):
    rec.front_end = "socket"
    sb, c = sandbox, sandbox.client()
    assert c.preferences(watchdog=False).ok
    sb.set_automine(False)
    try:
        before = sb.balance(sb.payees["rahul"])
        r = c.pay("rahul", "0.01")
        assert r.code == "unknown_outcome" and "watchdog is off" in r.message, r.message
        first = r.data["txs"][0]["tx_hash"]
        p = c.query("pending").data
        assert len(p) == 1 and p[0]["stuck"] is False       # < 180 s
        s = c.submit({"intent": "tx_control", "action": "speed_up", "target": "stuck"})
        assert s.ok and s.prompt_kinds() == ["approve"] and s.data["first_hash"] == first, s.message
        x = c.submit({"intent": "tx_control", "action": "cancel", "target": first})
        assert x.ok, x.message
        assert c.submit({"intent": "tx_control", "action": "speed_up", "target": first}).code == "cancelled"
        cl = c.tx_control("clear_pending")
        assert cl.ok and cl.data["waiting"] == 1 and cl.data["cleared"] == 0, cl.data
    finally:
        sb.set_automine(True)
        sb.mine(1)
    time.sleep(1)
    cl = sb.client().tx_control("clear_pending")
    assert cl.ok and cl.data["settled"] == 1, cl.data
    row = sb.client().query("pending").data
    assert row == [], row
    assert sb.balance(sb.payees["rahul"]) == before     # rahul never got the 0.01
