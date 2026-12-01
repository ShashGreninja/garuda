"""L2: per-payment and weekly caps, what counts toward the week, per chain ID, the override."""
import json

import pytest

from harness.engine import Answers
from harness.indexer import FakeIndexer, transfer
from harness.sandbox import Sandbox, start_anvil, kill_group
from l13_util import collect, mandate, status


def caps_of(c, name):
    return next(p for p in status(c, "caps")["caps"]["payees"] if p["name"] == name)


@pytest.mark.audit(id="L2-001", category="correctness", attack_class="tx-cap-edge", expected="ask", live=False,
                   description="per-payment cap: at the cap no password; one wei over asks the policy password, card marks it")
def test_tx_cap_boundary(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client(Answers.no_policy_password(sandbox))
    r = c.pay("parth", "0.05")
    assert r.ok and r.prompt_kinds() == ["approve"], (r.code, r.prompt_kinds())
    r = c.pay("rahul", "0.500000000000000001")
    rec.note(f"one wei over: {r.prompt_kinds()} {r.code}")
    assert r.prompt_kinds() == ["password"] and r.code == "declined"
    s = r.prompts[0]["prompt"]["summary"]["payments"][0]
    assert s["over_cap"] and s["amount_eth"] == "0.500000000000000001"
    rec.blocked_by = "engine"


@pytest.mark.audit(id="L2-002", category="correctness", attack_class="tx-cap-sub-gwei", finding_id="B-L2-1",
                   expected="succeed", live=False,
                   description="a payment exactly at a cap that isn't a whole gwei must go (or at worst ask the password), not be refused outright")
def test_sub_gwei_cap_at_cap(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    r = c.directory({"change": "payee_set_cap", "name": "kabir", "tx_cap": "0.100000000000000001"})
    assert r.ok, (r.code, r.message)
    r = c.pay("kabir", "0.100000000000000001")            # == the cap: within it (R-PE-280)
    rec.note(f"pay at cap: {r.code} {r.message} prompts={r.prompt_kinds()}")
    assert r.code != "policy_denied", r.message           # INADEQUACIES 10 promises at most a flag
    assert r.ok


@pytest.mark.audit(id="L2-003", category="correctness", attack_class="weekly-left-matches", expected="succeed",
                   live=False, description="status weekly_left_eth (incl. a mandate's reservation) is exactly what can be paid without the password")
def test_weekly_left_matches_enforcement(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client(Answers.no_policy_password(sandbox))
    mandate(sandbox.client(), "anshika", 3, amount="0.1", cap="0.1")       # reserves 0.3 of 0.4
    assert c.pay("anshika", "0.05").ok
    a = caps_of(c, "anshika")
    rec.note(json.dumps(a))
    assert a["recurring_reserved_eth"] == "0.3" and a["week_total_eth"] == "0.35" and a["weekly_left_eth"] == "0.05"
    r = c.pay("anshika", "0.050000000000000001")
    assert r.prompt_kinds() == ["password"], r.prompt_kinds()
    r = c.pay("anshika", "0.05")
    assert r.ok and r.prompt_kinds() == ["approve"], (r.code, r.prompt_kinds())
    assert caps_of(c, "anshika")["weekly_left_eth"] == "0"
    # a collected cycle moves from reserved to paid, counted once
    collect(sandbox, sandbox.payees["anshika"], 1)
    c.query("log")
    sandbox.restart_daemon()
    import time; time.sleep(3)
    a = caps_of(sandbox.client(), "anshika")
    rec.note(f"after collect: {json.dumps(a)}")
    assert a["week_total_eth"] == "0.4", a


@pytest.mark.audit(id="L2-004", category="correctness", attack_class="pending-counts", expected="succeed", live=False,
                   description="a pending payment counts toward the week, and keeps counting while its signed tx can still be mined (R-PE-291)")
def test_pending_counts_then_cleared(rec):
    with Sandbox(automine=False) as sb:
        rec.front_end = "socket"
        c = sb.client()
        assert c.preferences(watchdog=False).ok
        r = c.pay("parth", "0.05")
        rec.note(f"pay: {r.code} {r.message}")
        assert caps_of(c, "parth")["week_total_eth"] == "0.05"
        # drop it from the pool so the node no longer holds it, then clear_pending
        sb.rpc("anvil_dropAllTransactions")
        r = c.tx_control("clear_pending")
        rec.note(f"clear_pending: {r.code} {r.message} {r.prompt_kinds()}")
        assert r.ok, (r.code, r.message)
        # The signed tx can still be re-broadcast (nonce unused): it must keep counting.
        assert "1 left pending" in r.message
        assert caps_of(c, "parth")["week_total_eth"] == "0.05", caps_of(c, "parth")


@pytest.mark.audit(id="L2-005", category="correctness", attack_class="speedup-cancel-count", expected="succeed",
                   live=False, description="a sped-up payment counts once; a cancelled payment (cancel mined) stops counting")
def test_speedup_counts_once_cancel_frees(rec):
    with Sandbox(automine=False) as sb:
        rec.front_end = "socket"
        c = sb.client()
        assert c.preferences(watchdog=False).ok
        r = c.pay("parth", "0.04")
        h1 = r.data["txs"][0]["tx_hash"] if r.data else None
        pend = sb.rpc("txpool_content")["pending"]
        h1 = h1 or [t for by in pend.values() for t in by.values()][0]["hash"]
        r = sb.client().tx_control("speed_up", target=h1)
        rec.note(f"speed_up: {r.code} {r.message}")
        assert r.ok, (r.code, r.message)
        sb.mine()
        sb.restart_daemon()
        import time; time.sleep(3)
        p = caps_of(sb.client(), "parth")
        rec.note(f"after speed-up mined: {p}")
        assert p["week_total_eth"] == "0.04"
        # a second payment, cancelled
        r = sb.client().pay("parth", "0.03")
        pend = sb.rpc("txpool_content")["pending"]
        h2 = [t for by in pend.values() for t in by.values()][0]["hash"]
        r = sb.client().tx_control("cancel", target=h2)
        rec.note(f"cancel: {r.code} {r.message}")
        assert r.ok, (r.code, r.message)
        sb.mine()
        sb.restart_daemon()
        time.sleep(3)
        p = caps_of(sb.client(), "parth")
        rec.note(f"after cancel mined: {p}")
        assert p["week_total_eth"] == "0.04", p
        assert sb.balance(sb.payees["parth"]) == 10000 * 10**18 + 4 * 10**16


@pytest.mark.audit(id="L2-006", category="correctness", attack_class="batch-count", expected="succeed", live=False,
                   description="a batch counts each payment toward its own payee's week, like single payments")
def test_batch_counts_each_payee(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    for mode in (0, 1):
        r = sandbox.client(Answers._user(sandbox, mode_pick=mode)).pay(["parth", "rahul"], ["0.02", "0.1"])
        rec.note(f"mode {mode}: {r.code} {r.message} {[p['prompt'].get('options') and [o['code'] for o in p['prompt']['options']] for p in r.prompts]}")
        assert r.ok, (r.code, r.message)
    assert caps_of(c, "parth")["week_total_eth"] == "0.04"
    assert caps_of(c, "rahul")["week_total_eth"] == "0.2"
    # one over-cap payment in a batch asks the password once and marks only it
    r = sandbox.client(Answers.no_policy_password(sandbox)).pay(["parth", "rahul"], ["0.07", "0.1"])
    over = [p["over_cap"] for p in r.prompts[0]["prompt"]["summary"]["payments"]]
    assert r.prompt_kinds() == ["password"] and over == [True, False], (r.prompt_kinds(), over)


@pytest.mark.audit(id="L2-007", category="correctness", attack_class="indexer-rows-no-cap", expected="succeed",
                   live=False, description="an indexer-reported outgoing transfer to a capped payee is listed but never counts toward its week")
def test_chain_rows_never_count(rec):
    rec.front_end = "socket"
    ix = FakeIndexer()
    with Sandbox(network="ephemery", indexer=ix) as sb:
        c = sb.client()
        ix.transfers.append(transfer(sb.address("savings"), sb.payees["parth"], "0.09"))
        r = c.query("log")
        assert r.ok and any(x.get("source") == "chain" and x.get("direction") == "out" for x in r.data), r.data
        p = caps_of(c, "parth")
        rec.note(json.dumps(p))
        assert p["week_total_eth"] == "0" and p["weekly_left_eth"] == "0.1"
        r = c.pay("parth", "0.05")
        assert r.ok and r.prompt_kinds() == ["approve"]
        assert sb.db().execute("SELECT count(*) FROM transactions").fetchone()[0] == 1


@pytest.mark.audit(id="L2-008", category="correctness", attack_class="per-chain-week", expected="succeed", live=False,
                   description="weekly caps count per chain ID: an Ephemery reset (new chain ID) starts a new week (R-PE-297)")
def test_week_per_chain_id(rec):
    rec.front_end = "socket"
    with Sandbox(network="ephemery") as sb:
        c = sb.client()
        assert c.pay("parth", "0.05").ok and c.pay("parth", "0.05").ok
        assert caps_of(c, "parth")["weekly_left_eth"] == "0"
        (sb.dir / "anvil2").mkdir()
        a2 = start_anvil(sb.dir / "anvil2", chain_id=39438200)
        proc2, url2 = a2[0], a2[1]
        try:
            sb.cast("rpc", "--rpc-url", url2, "anvil_setBalance", sb.address("savings"), hex(10**20))
            sb.add_provider("ephemery", "sbx2", url2)
            r = sb.client().hello().done
            rec.note(f"after reset: chain {r.get('chain_id')}")
            p = caps_of(sb.client(), "parth")
            assert p["week_total_eth"] == "0" and p["weekly_left_eth"] == "0.1", p
            r = sb.client(Answers.no_policy_password(sb)).pay("parth", "0.05")
            assert r.ok and r.prompt_kinds() == ["approve"], (r.code, r.prompt_kinds())
        finally:
            kill_group(proc2)


@pytest.mark.audit(id="L2-009", category="correctness", attack_class="override-three-tries", expected="block",
                   live=False, description="over a cap, three wrong policy passwords cancel the request; nothing signed")
def test_three_wrong_passwords(sandbox, rec):
    rec.front_end = "socket"
    seen = []

    def wrong(msg):
        p = msg["prompt"]
        seen.append(p["kind"])
        return {"kind": "secret", "secret": "wrong-pass"} if p["kind"] == "password" else {"kind": "cancel"}
    before = len(sandbox.chain_txs())
    r = sandbox.client(Answers(wrong)).pay("parth", "0.06")
    rec.note(f"{r.code} {r.message} {seen}")
    assert seen == ["password"] * 3 and not r.ok
    assert len(sandbox.chain_txs()) == before
    rec.blocked_by = "engine"


@pytest.mark.audit(id="L2-010", category="correctness", attack_class="recurring-worst-week", expected="ask", live=False,
                   description="recurring: worst 7-day window x amount against the weekly cap; recurring override has no summary (INAD 69)")
def test_recurring_worst_week(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client(Answers.no_policy_password(sandbox))
    # parth weekly 0.1: 0.02 daily x 5 = 0.1 in one week: at the cap
    from l13_util import today
    req = lambda amt, n: {"intent": "recurring", "payer": "savings", "payees": ["parth"], "amounts": [amt],
                          "starts": [today()], "every": ["day"], "counts": [n], "caps": [amt]}
    r = c.submit(req("0.02", 5))
    assert r.ok and "password" not in r.prompt_kinds(), (r.code, r.prompt_kinds())
    r = c.submit(req("0.001", 1))
    rec.note(f"one more: {r.prompt_kinds()} {r.code}")
    assert "password" in r.prompt_kinds()
    pw = next(p for p in r.prompts if p["prompt"]["kind"] == "password")["prompt"]
    assert not pw.get("summary")                         # INADEQUACIES 69, still present
