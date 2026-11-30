"""L7 differential: the JSON-RPC and GraphQL indexer backends (D153) fed the same chain must
store and show the same history. GraphQL items are grouped per transaction as the real
endpoint does (INDEXER-API §12: `TxActivity { direction roles transaction transfers }`, the
EIP-7708 copy among `transfers`), which the harness's own fake doesn't do."""
import time

import pytest

from harness.indexer import FakeIndexer, transfer
from harness.sandbox import Sandbox

NATIVE = "0xfffffffffffffffffffffffffffffffffffffffe"
TOKEN = "0x" + "70" * 20


class GroupedGraphQl(FakeIndexer):
    """GraphQL answers grouped per transaction hash; JSON-RPC answers unchanged (flat items)."""

    def _graphql(self, body):
        q, v = body.get("query", ""), body.get("variables") or {}
        if "syncStatus" in q:
            return super()._graphql(body)
        self.calls.append("graphql:activity")
        me = v["address"].lower()
        frm = (v.get("range") or {}).get("fromBlock", 0)
        groups = {}
        for t in self._items_for(v["address"], {"from_block": frm}):
            g = groups.setdefault(t["hash"], {"tx": None, "xfers": []})
            if t.get("kind") == "token":
                g["xfers"].append(t)
            else:
                g["tx"] = t
        items = []
        for h, g in groups.items():
            t = g["tx"] or {**g["xfers"][0], "from": "0x" + "de" * 20, "to": g["xfers"][0]["token"], "value": "0"}
            tx = {"hash": h, "blockNumber": t["block"], "timestamp": t.get("timestamp"), "valueWei": t["value"],
                  "status": "FAILED" if t.get("status") == "failed" else "SUCCESS",
                  "from": {"address": t["from"]}, "to": {"address": t["to"]} if t.get("to") else None,
                  "createdContract": None}
            xf = [{"blockNumber": x["block"], "txHash": h, "timestamp": x.get("timestamp"), "kind": "ERC20",
                   "amount": x["value"], "nftId": None, "token": {"address": x["token"]},
                   "from": {"address": x["from"]}, "to": {"address": x["to"]}} for x in g["xfers"]]
            f, to = str(t["from"]).lower(), str(t.get("to") or "").lower()
            d = "SELF" if f == me == to else "OUT" if f == me else "IN" if to == me else "OTHER"
            items.append({"__typename": "TxActivity", "direction": d, "roles": [], "transaction": tx, "transfers": xf})
        return 200, {"data": {"account": {"activity": {"items": items,
                                                       "pageInfo": {"nextCursor": None, "hasNextPage": False}}}}}


def scenario(S, T, R, now):
    h = lambda n: "0x" + ("%02x" % n) * 32
    t_in = transfer(R, S, "0.3", block=10, timestamp=now - 3600, tx_hash=h(1))
    rows = [t_in, {**t_in, "kind": "token", "token": NATIVE},                     # ETH + its EIP-7708 copy
            transfer(S, S, "0.01", block=11, timestamp=now - 3000, tx_hash=h(2)),  # self
            transfer(S, T, "0.02", block=12, timestamp=now - 2000, tx_hash=h(3)),  # between wallets
            transfer(S, R, "0.06", block=14, timestamp=now - 1000, tx_hash=h(4), status="failed"),
            {**transfer("0x" + "ab" * 20, S, "0.04", block=15, tx_hash=h(5), timestamp=now - 900),
             "kind": "token", "token": NATIVE},                                    # ETH via a contract (log only)
            {**transfer(R, S, "0", block=16, timestamp=now - 800, tx_hash=h(6)), "kind": "token", "token": TOKEN,
             "value": "5000000"}]                                                  # an ERC-20, no symbol
    return rows


def run(api):
    ix = GroupedGraphQl()
    with Sandbox(network="ephemery", indexer=ix, wallets=("savings", "travel"), seed="empty",
                 daemon_env={"POLICY_INDEXER_API": api}) as sb:
        c = sb.client()
        R = "0x" + "99" * 20
        names = {sb.address("savings").lower(): "<savings>", sb.address("travel").lower(): "<travel>", R: "<rahul>"}
        ix.transfers += scenario(sb.address("savings"), sb.address("travel"), R, 1_795_600_000)
        log = c.query("log", limit=100)
        assert log.ok, (api, log.code, log.message)
        act = c.submit({"intent": "activity"})
        assert act.ok, (api, act.code, act.message)
        norm = lambda s: names.get(str(s).lower(), s)
        L = sorted((r["txHash"], r["direction"], r["wallet"], r["amountDisplay"], r["status"], r["occurredAt"],
                    norm(r["counterpartyAddress"]), r["assetType"]) for r in log.data)
        A = sorted((r["tx_hash"], r["direction"], r["wallet"], r["amount_atomic"], r["asset"], r["failed"], r["time"],
                    norm(r["counterparty"])) for r in act.data["rows"])
        return L, A, list(ix.calls)


@pytest.mark.audit(live=False, id="L07-020", category="correctness", attack_class="indexer-backend-differential", expected="succeed",
                   description="the same chain through JSON-RPC and GraphQL gives the same history and activity rows "
                               "(EIP-7708 copy once, self, between wallets, failed, log-only ETH, a token)")
def test_jsonrpc_and_graphql_agree(rec):
    rec.front_end = "socket"
    lj, aj, cj = run("jsonrpc")
    lg, ag, cg = run("graphql")
    rec.note(f"jsonrpc log {lj}\ngraphql log {lg}\ncalls {cj} / {cg}")
    assert any(c.startswith("graphql:") for c in cg) and "idx_addressActivity" in cj
    assert len([r for r in lj if r[0] == "0x" + "01" * 32]) == 1, "EIP-7708 copy twice (JSON-RPC)"
    assert lj == lg, "history differs between backends"
    assert aj == ag, "activity differs between backends"
