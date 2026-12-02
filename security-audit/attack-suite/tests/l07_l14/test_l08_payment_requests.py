"""L8: payment requests (PO 3.6, D102) and `activity`'s "fits an open request" marking (PO 3.9,
D145). Sources quoted in the bug file."""
import time

import pytest

from harness import run_cargo_test
from harness.engine import Answers
from harness.indexer import FakeIndexer, transfer
from harness.sandbox import Sandbox


def req(c, **kw):
    return c.submit({"intent": "request", **kw})


@pytest.mark.audit(live=False, id="L08-001", category="correctness", attack_class="request-lifecycle", expected="succeed",
                   description="create answers an EIP-681 link on a confirm; mark_paid/cancel need a confirm, set "
                               "settled_at, refuse a second time; bad shapes are refused with the documented codes")
def test_request_lifecycle(sandbox, rec):
    rec.front_end = "socket"
    c = sandbox.client()
    S = sandbox.address("savings")
    r = req(c, wallet="savings", counterparty="rahul", amount="0.25")
    assert r.ok and r.prompt_kinds() == ["confirm"], (r.code, r.message)
    assert r.data == {"id": 1, "uri": f"ethereum:{S}@31337?value=250000000000000000", "amount_eth": "0.25",
                      "asset": "ETH", "network": "anvil", "chain_id": 31337}, r.data
    one_wei = req(c, wallet="savings", counterparty=sandbox.payees["anshika"], amount="0.000000000000000001")
    assert one_wei.data["uri"].endswith("?value=1") and one_wei.data["id"] == 2
    assert req(c, wallet="savings", counterparty="rahul", amount="1").ok
    d = c.submit({"intent": "request", "wallet": "savings", "counterparty": "rahul", "amount": "1"},
                 answers=Answers.decline())
    assert d.code == "declined"
    assert req(c, wallet="nobody", counterparty="rahul", amount="1").code == "unknown_payer"
    assert req(c, wallet="savings", counterparty="stranger", amount="1").code == "unknown_payee"
    assert req(c, wallet="savings", counterparty=S, amount="1").code == "bad_request"
    assert req(c, wallet="savings", counterparty="rahul", amount="1", asset="USDC").code == "unsupported"
    assert req(c, wallet="savings", counterparty="rahul", amount="1", memo="x").code == "bad_request"
    assert req(c, action="cancel", id=1, amount="1").code == "bad_request"
    assert req(c, action="cancel", id=0).code == "bad_request"
    assert req(c, action="cancel", id="1").code == "bad_request"

    m = req(c, action="mark_paid", id=1)
    assert m.ok and m.data == {"id": 1, "status": "paid"} and m.prompt_kinds() == ["confirm"]
    lines = " ".join(l["text"] for l in m.prompts[0]["prompt"]["lines"])
    assert "#1" in lines and "0.25 ETH" in lines and "rahul" in lines and "savings" in lines, lines
    assert req(c, action="mark_paid", id=1).code == "not_pending"
    assert req(c, action="cancel", id=1).code == "not_pending"
    assert req(c, action="cancel", id=2).data == {"id": 2, "status": "cancelled"}
    assert req(c, action="cancel", id=99).code == "not_found"
    st = c.submit({"intent": "status", "sections": ["requests"]}).data["requests"]
    by = {x["id"]: x for x in st}
    assert [x["id"] for x in st] == [3, 2, 1], st
    assert by[1]["status"] == "paid" and by[1]["settled_at"] and by[2]["status"] == "cancelled"
    assert by[3]["status"] == "pending" and by[3]["settled_at"] is None
    assert [x["id"] for x in c.submit({"intent": "status", "sections": ["requests"], "payees": ["anshika"]}).data["requests"]] == [2]
    assert sandbox.db().execute("SELECT count(*) FROM transactions").fetchone()[0] == 0, "a request sent something"


@pytest.mark.audit(live=False, id="L08-002", category="correctness", attack_class="request-fits-marking", finding_id="B-L8-1",
                   expected="succeed",
                   description="after the user marks #1 paid with the one transfer that fit it, activity says the same "
                               "transfer fits the identical request #2")
def test_fits_marking_does_not_reuse_a_closing_transfer(rec):
    rec.front_end = "socket"
    ix = FakeIndexer()
    with Sandbox(network="ephemery", indexer=ix) as sb:
        c = sb.client()
        S, R = sb.address("savings"), sb.payees["rahul"]
        assert req(c, wallet="savings", counterparty="rahul", amount="0.1").data["id"] == 1
        assert req(c, wallet="savings", counterparty="rahul", amount="0.1").data["id"] == 2
        now = int(time.time())
        pay = transfer(R, S, "0.1", block=20, timestamp=now + 5)
        early = transfer(R, S, "0.1", block=19, timestamp=now - 3600)            # before both requests
        failed = transfer(R, S, "0.1", block=21, timestamp=now + 6, status="failed")
        ix.transfers += [pay, early, failed]
        a = c.submit({"intent": "activity"})
        assert a.ok, a.message
        assert a.data["requests_matched"] == [{"id": 1, "tx_hash": pay["hash"]}], a.data["requests_matched"]
        assert req(c, action="mark_paid", id=1).ok
        a2 = c.submit({"intent": "activity"})
        rec.note(f"after mark_paid #1: {a2.data['requests_matched']}; rows "
                 f"{[(r['tx_hash'][:10], r['matches_request'], r['summary']) for r in a2.data['rows']]}")
        st = {x["id"]: x["status"] for x in c.submit({"intent": "status", "sections": ["requests"]}).data["requests"]}
        assert st == {1: "paid", 2: "pending"}, "activity changed a request"
        assert a2.data["requests_matched"] == [], "the transfer that closed #1 is offered as paying #2"


@pytest.mark.audit(live=False, id="L08-003", category="correctness", attack_class="request-fits-marking", finding_id="B-L8-1",
                   expected="succeed", description="Rust PoC of B-L8-1 against activity::answer (l08_request_matching.rs)")
def test_request_matching_rust(rec):
    rec.front_end = "none"
    ok, out = run_cargo_test("security-audit/poc/rust/tests/l08_request_matching.rs")
    rec.note(out[-2000:])
    assert ok, out[-2000:]
