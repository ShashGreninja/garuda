"""FakeIndexer: a loopback chain indexer (JSON-RPC, and the GraphQL endpoint) with scripted
answers, logging every request (headers that carry a token included) to indexer.jsonl.

Shapes follow docs/policy-engine/INDEXER-API.md as the daemon reads them
(engine/src/daemon/indexer.rs, activity.rs, graphql.rs):

    ix = FakeIndexer(transfers=[transfer(sb_addr, "in", "0.5", frm=STRANGER)], chain_id=EPHEMERY)
    with Sandbox(network="ephemery", indexer=ix) as sb: ...

It can lie: invented or missing transfers, a wrong chain ID, huge or slow answers (`delay`),
terminal escapes in any field, or fail (`fail="http500" | "rpc_error" | "html" | "auth"`).
`token=(cf_id, cf_secret)` puts an access token in the daemon's env (use the sandbox's token
canaries); the fake logs the headers it gets but does not check them.
"""
import secrets
import time
from decimal import Decimal

from .proxies import StubServer

EPHEMERY_CHAIN_ID = 39_438_166          # in the engine's pinned range (cast.rs EPHEMERY_BASE + 165..999)


def transfer(frm, to, value_eth, block=10, timestamp=None, tx_hash=None, **extra):
    """One `idx_addressActivity` item, JSON-RPC layout (`kind: tx`). Any field can be overridden
    or added (e.g. `symbol`, `token`, `status`)."""
    return {"kind": "tx", "hash": tx_hash or "0x" + secrets.token_hex(32), "from": frm, "to": to,
            "value": str(int(Decimal(str(value_eth)) * 10**18)), "block": block,
            "timestamp": timestamp or int(time.time()) - 60, "status": "success", **extra}


class FakeIndexer:
    def __init__(self, transfers=(), chain_id=EPHEMERY_CHAIN_ID, delay=0.0, fail=None, indexed_block=1000,
                 token=None):
        self.transfers, self.chain_id, self.fail = list(transfers), chain_id, fail
        self.indexed_block, self.delay = indexed_block, delay
        self.token = token        # (cf_id, cf_secret) put in the daemon's env (the token canaries); logged, not checked
        self.server = None
        self.calls = []

    def start(self, log_path):
        self.server = StubServer(self._answer, log_path, self.delay)
        self.url = self.server.url + "/"
        return self

    def close(self):
        if self.server:
            self.server.close()

    def env(self, api="jsonrpc") -> dict:
        """What the sandbox daemon's environment gets: never the default host."""
        e = {"POLICY_INDEXER_URL": self.url, "POLICY_INDEXER_GRAPHQL_URL": self.url + "graphql",
             "POLICY_INDEXER_API": api}
        if self.token:
            e["CF_ID"], e["CF_SECRET"] = self.token
        return e

    # -- answers ----------------------------------------------------------------------------
    def _items_for(self, address, opts):
        a = address.lower()
        frm = (opts or {}).get("from_block", 0)
        return [t for t in self.transfers
                if a in (str(t.get("from", "")).lower(), str(t.get("to", "")).lower()) and t.get("block", 0) >= frm]

    def _answer(self, method, path, body):
        if self.fail == "http500":
            return 500, b"boom"
        if self.fail == "auth":
            return 302, {"redirect": "login"}
        if self.fail == "html":
            return 200, b"<html>login</html>"
        if path.rstrip("/").endswith("graphql"):
            return self._graphql(body or {})
        if not isinstance(body, dict):
            return 400, {"error": "not json"}
        self.calls.append(body.get("method"))
        rid, m, params = body.get("id"), body.get("method"), body.get("params") or []
        if self.fail == "rpc_error":
            return 200, {"jsonrpc": "2.0", "id": rid, "error": {"code": -32603, "message": "scripted failure"}}
        if m == "eth_chainId":
            res = hex(self.chain_id)
        elif m == "idx_syncStatus":
            res = {"chain_id": self.chain_id, "indexed_block": self.indexed_block, "node_head": self.indexed_block,
                   "blocks_behind": 0, "finalized_block": self.indexed_block, "backfill_done": True}
        elif m == "idx_addressActivity":
            res = {"items": self._items_for(params[0], params[1] if len(params) > 1 else {}), "next_cursor": None}
        else:
            return 200, {"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": f"no method {m}"}}
        return 200, {"jsonrpc": "2.0", "id": rid, "result": res}

    def _graphql(self, body):
        q, v = body.get("query", ""), body.get("variables") or {}
        self.calls.append("graphql:" + ("syncStatus" if "syncStatus" in q else "activity"))
        if "syncStatus" in q:
            return 200, {"data": {"syncStatus": {"chainId": self.chain_id, "indexedBlock": self.indexed_block,
                                                 "nodeHead": self.indexed_block, "safeBlock": self.indexed_block,
                                                 "finalizedBlock": self.indexed_block, "blocksBehind": 0,
                                                 "backfillDone": True, "secondsSinceLastBlock": 1, "lastReorg": None}}}
        frm = (v.get("range") or {}).get("fromBlock", 0)
        items = [{"__typename": "TxActivity", "direction": "IN" if str(t["to"]).lower() == v["address"].lower() else "OUT",
                  "roles": [], "transfers": [],
                  "transaction": {"hash": t["hash"], "blockNumber": t["block"], "timestamp": t["timestamp"],
                                  "valueWei": t["value"], "status": str(t.get("status", "success")).upper(),
                                  "from": {"address": t["from"]}, "to": {"address": t["to"]}}}
                 for t in self._items_for(v["address"], {"from_block": frm})]
        return 200, {"data": {"account": {"activity": {"items": items,
                                                       "pageInfo": {"nextCursor": None, "hasNextPage": False}}}}}
