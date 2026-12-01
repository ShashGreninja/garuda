"""L7: history with chain rows on Ephemery (FakeIndexer, JSON-RPC backend), the 30 s sync skip,
the 1000-row cap, exports, summaries, and the per-chain filter of SQL reads (B-L7-4).

Sources: ES §3 "Chain transfers (D147)" and "Summaries (D95)", ES §2 `log`, D132, D148, D150,
D152, PE-INAD 77. Every test asserts the documented behaviour."""
import time

import pytest

from harness.indexer import FakeIndexer, transfer
from harness.sandbox import Sandbox, start_anvil, kill_group

NATIVE = "0xfffffffffffffffffffffffffffffffffffffffe"


def chain(rows):
    return [r for r in rows if r.get("source") == "chain"]


@pytest.mark.audit(live=False, id="L07-001", category="correctness", attack_class="chain-merge-filters", expected="succeed",
                   description="engine and chain rows merge once (EIP-7708 copy once, own payment once), direction/"
                               "status/tags/time filters keep and drop the documented rows")
def test_chain_rows_merge_and_filter(rec):
    rec.front_end = "socket"
    ix = FakeIndexer()
    with Sandbox(network="ephemery", indexer=ix, wallets=("savings", "travel")) as sb:
        c = sb.client()
        S, T, R = sb.address("savings"), sb.address("travel"), sb.payees["rahul"]
        paid = c.pay("rahul", "0.01")
        assert paid.ok, paid.message
        own_hash = paid.data["txs"][0]["tx_hash"]
        now = int(time.time())
        t_in = transfer(R, S, "0.3", block=10, timestamp=now - 3600)
        copy = {**t_in, "kind": "token", "token": NATIVE, "symbol": "ETH", "decimals": 18}
        t_own = transfer(S, R, "0.01", block=11, timestamp=now - 60, tx_hash=own_hash)
        t_between = transfer(S, T, "0.02", block=12, timestamp=now - 2000)
        t_notime = transfer(R, S, "0.04", block=13)
        t_notime.pop("timestamp")
        t_old = transfer(R, S, "0.05", block=5, timestamp=now - 40 * 86400)
        t_fail = transfer(S, R, "0.06", block=14, timestamp=now - 1000, status="failed")
        ix.transfers += [t_in, copy, t_own, t_between, t_notime, t_old, t_fail]
        rec.input = {"indexer_transfers": len(ix.transfers)}

        allr = c.query("log")
        assert allr.ok, allr.message
        hashes = [r["txHash"].lower() for r in allr.data]
        assert hashes.count(t_in["hash"]) == 1, "EIP-7708 copy stored/shown twice"
        assert hashes.count(own_hash.lower()) == 1, "own payment shown twice (engine + chain)"
        assert [r["source"] for r in allr.data if r["txHash"].lower() == own_hash.lower()] == ["engine"]
        row = next(r for r in allr.data if r["txHash"] == t_in["hash"])
        assert row["txId"] == "chain:" + t_in["hash"] and row["direction"] == "in"
        assert row["payeeName"] == "savings" and row["counterpartyName"] == "rahul"
        assert row["summary"].endswith("Seen on chain by the indexer."), row["summary"]
        # A transfer between the user's wallets: both sides in history (D150), once in all_transfers.
        assert sorted(r["direction"] for r in allr.data if r["txHash"] == t_between["hash"]) == ["in", "out"]

        ins = c.query("log", direction="in").data
        assert ins and all(r["source"] == "chain" and r["direction"] == "in" for r in ins)
        outs = c.query("log", direction="out").data
        assert {r["source"] for r in outs} == {"engine", "chain"} and all(r.get("direction", "out") == "out"
                                                                           for r in outs if r["source"] == "chain")
        assert c.query("log", direction="sideways").code == "refused"

        recent = c.query("log", since="7d").data
        rh = {r["txHash"] for r in recent}
        assert t_notime["hash"] not in rh, "a chain row without a time matched a time filter"
        assert t_old["hash"] not in rh and t_in["hash"] in rh
        assert c.query("log", until="2026-01-01").data == [] or all(
            r["source"] == "engine" for r in c.query("log", until="2026-01-01").data)

        assert chain(c.query("log", status="sent").data) == []
        assert [r["txHash"] for r in chain(c.query("log", status="reverted").data)] == [t_fail["hash"]]
        assert t_fail["hash"] not in {r["txHash"] for r in c.query("log", status="confirmed").data}
        assert chain(c.query("log", tags=["rent"]).data) == []
        assert c.query("log", tags=["nosuchtag"]).ok

        n = c.query("sql", sql="SELECT count(*) FROM all_transfers WHERE tx_hash = '%s'" % t_between["hash"])
        assert n.ok and n.data["rows"] == [[1]], n.data
        n = c.query("sql", sql="SELECT count(*) FROM all_transfers WHERE lower(tx_hash) = '%s'" % own_hash.lower())
        assert n.ok and n.data["rows"] == [[1]], n.data


@pytest.mark.audit(live=False, id="L07-002", category="correctness", attack_class="sync-30s-skip", expected="succeed",
                   description="a history read within 30 s of a sync doesn't call the indexer; after 30 s it does; "
                               "activity always syncs")
def test_sync_skip_window(rec):
    rec.front_end = "socket"
    ix = FakeIndexer()
    with Sandbox(network="ephemery", indexer=ix) as sb:
        c = sb.client()
        ix.transfers.append(transfer(sb.payees["rahul"], sb.address("savings"), "0.3"))
        assert c.query("log").ok
        first = list(ix.calls)
        assert "idx_addressActivity" in first
        assert c.query("log").ok and c.submit({"intent": "history"}).ok
        assert ix.calls == first, f"indexer called within 30 s: {ix.calls[len(first):]}"
        assert c.submit({"intent": "activity"}).ok
        assert len(ix.calls) > len(first), "activity did not sync"
        mark = len(ix.calls)
        time.sleep(31)
        assert c.query("log").ok
        assert "idx_addressActivity" in ix.calls[mark:], "no sync after the 30 s window"
        rec.timings = {"calls": len(ix.calls)}


@pytest.mark.audit(live=False, id="L07-003", category="correctness", attack_class="log-row-cap", expected="succeed",
                   description="query log answers at most 1000 rows (limit 0 = 20) even with 1100 chain rows; "
                               "exports hold engine payments only")
def test_log_cap_and_exports_with_many_chain_rows(rec):
    rec.front_end = "socket"
    ix = FakeIndexer()
    with Sandbox(network="ephemery", indexer=ix, seed="empty") as sb:
        c = sb.client()
        S = sb.address("savings")
        now = int(time.time())
        ix.transfers += [transfer("0x" + "%040x" % (i + 1), S, "0.001", block=100 + i, timestamp=now - 5000 + i)
                         for i in range(1100)]
        r = c.query("log", limit=5000)
        assert r.ok, r.message
        assert len(r.data) == 1000, len(r.data)
        assert r.data[0]["blockNumber"] == 1199, "not newest first"
        assert len(c.query("log").data) == 20
        csv = c.query("log", format="csv", limit=5000)
        assert csv.ok and csv.data["rows"] == 0 and csv.data["truncated"] is False, csv.data


@pytest.mark.audit(live=False, id="L07-004", category="correctness", attack_class="export-truncation-summary", expected="succeed",
                   description="csv/json exports: header, rows, truncated when more match; formula escape; "
                               "summary sentence with the weekly-cap line only in txs[]")
def test_exports_and_summaries(rec):
    rec.front_end = "socket"
    with Sandbox(seed="history") as sb:
        c = sb.client()
        csv = c.query("log", format="csv").data
        lines = csv["csv"].strip("\n").split("\n")
        assert lines[0].startswith("tx_id,occurred_utc") and len(lines) == 9 and csv["rows"] == 8
        assert csv["truncated"] is False
        cut = c.query("log", format="csv", limit=3).data
        assert cut["rows"] == 3 and cut["truncated"] is True
        js = c.query("log", format="json", limit=8).data
        assert js["rows"] == 8 and js["truncated"] is False and len(js["data"]) == 8
        # An unknown format doesn't parse as a message: `done` `bad_message` with `re: ""` (ES §1 Framing).
        c.send({"type": "query", "query": {"what": "log", "format": "xml"}})
        bad = c.recv()
        assert (bad["type"], bad["code"], bad["re"]) == ("done", "bad_message", ""), bad
        rent = [l for l in lines[1:] if ",rent," in l]
        assert len(rent) == 3, lines
        time.sleep(1.1)   # history orders by whole seconds (occurred_at, created_at): no same-second tie
        p = c.pay("rahul", "0.1")
        assert p.ok, p.message
        s = p.data["txs"][0]["summary"]
        # rahul: weekly 1 ETH, already 0.1+0.05+0.02 = 0.17 this week, now +0.1.
        assert s == "Sent 0.1 ETH to rahul from savings on anvil, for rent. rahul has 0.73 ETH of the 1 ETH weekly cap left.", s
        hist = c.query("log", limit=1).data[0]["summary"]
        assert hist == "Sent 0.1 ETH to rahul from savings on anvil, for rent.", hist


@pytest.mark.audit(live=False, id="L07-005", category="correctness", attack_class="chain-id-filter-sql", finding_id="B-L7-4",
                   expected="succeed",
                   description="after an Ephemery reset, history shows nothing received on the new chain but insight "
                               "over all_transfers still sums the old iteration's transfers")
def test_sql_reads_filter_chain_rows_by_active_chain(rec):
    rec.front_end = "socket"
    ix = FakeIndexer()
    with Sandbox(network="ephemery", indexer=ix, seed="empty") as sb:
        c = sb.client()
        ix.transfers.append(transfer("0x" + "77" * 20, sb.address("savings"), "0.3", block=10))
        assert len(c.query("log", direction="in").data) == 1
        # Ephemery resets: a new iteration's chain ID, the indexer on it, nothing received yet.
        proc, url = start_anvil(sb.dir, chain_id=39_438_167)
        try:
            ix.chain_id, ix.transfers = 39_438_167, []
            r = c.network("add_rpc", "ephemery", rpc="reset", url=url)
            assert r.ok, r.message
            r = c.network("use", "ephemery", rpc="reset")
            assert r.ok and r.data["chain_id"] == 39_438_167, (r.code, r.data)
            time.sleep(1)
            hist = c.submit({"intent": "history", "direction": "in"})
            assert hist.ok and hist.data == [], hist.data
            q = "SELECT coalesce(sum(amount_gwei), 0) AS received_gwei FROM all_transfers WHERE direction = 'in'"
            ins = c.submit({"intent": "insight", "sql": q})
            rec.note(f"history in: {hist.data}; insight received: {ins.data}")
            assert ins.ok, ins.message
            assert ins.data["rows"] == [[0]], f"insight counts another chain's transfers: {ins.data['rows']}"
        finally:
            kill_group(proc)
