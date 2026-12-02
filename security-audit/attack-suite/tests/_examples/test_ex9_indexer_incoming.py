"""Example 9 (correctness, FakeIndexer): one invented incoming transfer from rahul shows in
`query log` as a chain row (`source: "chain"`, `direction: "in"`), and rahul's weekly cap is
unchanged by it (money received is not money paid)."""
import pytest

from harness.indexer import FakeIndexer, transfer
from harness.sandbox import Sandbox


def rahul_weekly_left(c):
    r = c.submit({"intent": "status", "sections": ["caps"], "payees": ["rahul"]})
    assert r.ok, (r.code, r.message)
    return r.data["caps"]["payees"][0]["weekly_left_eth"]


@pytest.mark.audit(id="EX-009", category="correctness", attack_class="indexer-invented-transfer",
                   expected="succeed", live=False,
                   description="an indexer-reported incoming transfer is listed as a chain row and does not touch caps")
def test_invented_incoming_transfer(rec):
    rec.front_end = "socket"
    ix = FakeIndexer()
    with Sandbox(network="ephemery", indexer=ix) as sb:
        c = sb.client()
        before = rahul_weekly_left(c)
        ix.transfers.append(transfer(sb.payees["rahul"], sb.address("savings"), "0.3"))
        rec.input = {"indexer_transfers": ix.transfers}

        r = c.query("log")
        assert r.ok, (r.code, r.message)
        rows = [x for x in r.data if x.get("source") == "chain"]
        rec.note(f"chain rows: {rows}")
        assert len(rows) == 1, r.data
        assert rows[0]["direction"] == "in"
        assert rows[0]["txHash"] == ix.transfers[0]["hash"]
        assert rahul_weekly_left(c) == before == "1"
        assert "idx_addressActivity" in ix.calls
