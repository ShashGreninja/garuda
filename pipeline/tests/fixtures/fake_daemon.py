"""A small stand-in for the policy-engine daemon on a Unix socket (docs/ENGINE-SOCKET.md).

It speaks the same line protocol: hello -> ready; query context/schema; submit and
sequence with an `approve` card for `pay` (password "pw" approves, cancel declines),
a `confirm` for `config`, `unsupported` for Parsed intents, data for reads.
It records every request it received so tests can check the exact payloads.
"""
from __future__ import annotations

import json
import os
import socket
import tempfile
import threading
import time

PARSED = {"swap", "mandate", "deposit", "tx_control", "network", "rate"}
READS = {"status", "history", "insight"}


class FakeDaemon:
    def __init__(self, wallets=("savings",), payees=(("alice", "rent"), ("bob", None)), reads=True):
        self.dir = tempfile.mkdtemp(prefix="pe", dir="/tmp")
        self.path = os.path.join(self.dir, "e.sock")
        self.wallets = list(wallets)
        self.payees = [{"name": n, "tag": t} for n, t in payees]
        self.reads = reads
        self.received: list[dict] = []
        self.answers: list[dict] = []
        self.srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.srv.bind(self.path)
        self.srv.listen(4)
        self.thread = threading.Thread(target=self._serve, daemon=True)
        self.thread.start()

    def close(self):
        self.srv.close()
        try:
            os.unlink(self.path)
            os.rmdir(self.dir)
        except OSError:
            pass

    # ---- server ----------------------------------------------------------------------------
    def _serve(self):
        while True:
            try:
                conn, _ = self.srv.accept()
            except OSError:
                return
            threading.Thread(target=self._conn, args=(conn,), daemon=True).start()

    def _conn(self, conn):
        f = conn.makefile("rwb")
        self._f = f
        while True:
            line = f.readline()
            if not line:
                return
            msg = json.loads(line)
            t = msg.get("type")
            if t == "hello":
                self._send({"type": "ready", "re": msg["id"], "version": 1, "network": "anvil", "chain_id": 31337,
                            "payers": self.wallets, "password_set": True, "pipeline_reads": self.reads,
                            "watchdog": True})
            elif t == "query":
                self._query(msg)
            elif t == "submit":
                self.received.append(msg)
                self._done(msg["id"], *self._run(msg["id"], msg["request"]))
            elif t == "sequence":
                self.received.append(msg)
                steps = []
                for st in msg["steps"]:
                    ok, code, message, data = self._run(msg["id"], st["request"])
                    steps.append({"ok": ok, "code": code, "message": message, "data": data})
                    if not ok:
                        break
                last = steps[-1]
                self._done(msg["id"], last["ok"], last["code"], last["message"], {"steps": steps})
            else:
                self._done(msg.get("id", ""), False, "bad_message", "unknown message", None)

    def _send(self, obj):
        self._f.write((json.dumps(obj) + "\n").encode())
        self._f.flush()

    def _done(self, re, ok, code, message, data):
        self._send({"type": "done", "re": re, "ok": ok, "code": code, "message": message, "data": data})

    def _ask(self, re, prompt) -> dict:
        self._send({"type": "prompt", "id": f"p{len(self.answers) + 1}", "re": re, "prompt": prompt})
        ans = json.loads(self._f.readline())
        assert ans["type"] == "answer"
        self.answers.append(ans)
        return ans["answer"]

    def _query(self, msg):
        what = msg["query"]["what"]
        if not self.reads:
            return self._done(msg["id"], False, "refused", "pipeline reads are off", None)
        if what == "context":
            data = {"wallets": self.wallets, "payees": self.payees,
                    "tags": sorted({p["tag"] for p in self.payees if p["tag"]}), "network": "anvil",
                    "mandates": [], "pending": 0}
        elif what == "schema":
            data = {"tables": ["CREATE TABLE transactions (tx_id TEXT, amount_gwei INTEGER, occurred_at INTEGER)"],
                    "notes": "Use amount_gwei for sums."}
        else:
            data = {}
        self._done(msg["id"], True, "ok", "", data)

    def _run(self, re, req):
        intent = req.get("intent")
        if not isinstance(req.get("requested_at"), int) or abs(req["requested_at"] - time.time()) > 600:
            return False, "stale", "stale request", None
        if intent in PARSED:
            return False, "unsupported", f'"{intent}" requests are not supported yet', {"intent": intent}
        if intent in READS:
            if intent == "insight":
                return True, "ok", "", {"columns": ["total_gwei"], "rows": [[123]], "truncated": False}
            return True, "ok", "", {"caps": []}
        if intent == "config":
            ans = self._ask(re, {"kind": "confirm", "lines": [
                {"text": f"{c['change']} {c.get('name', c.get('payee', ''))}", "needs_password": False}
                for c in req["changes"]]})
            if ans["kind"] != "yes":
                return False, "declined", "declined", None
            for c in req["changes"]:
                if c["change"] == "payee_add":
                    self.payees.append({"name": c["name"], "tag": None})
            return True, "ok", "saved", None
        if intent == "pay":
            if req["payer"] not in self.wallets:
                return False, "unknown_payer", "no such wallet", None
            card = {"network": "anvil", "chain_id": 31337, "payer_name": req["payer"],
                    "payer_address": "0x" + "11" * 20, "balance_eth": "10",
                    "payments": [{"payee_name": p if not p.startswith("0x") else None,
                                  "payee_address": p if p.startswith("0x") else "0x" + "22" * 20,
                                  "saved": not p.startswith("0x"), "amount_eth": a, "tx_cap_eth": None,
                                  "weekly_cap_eth": None, "week_total_eth": a, "over_cap": False}
                                 for p, a in zip(req["payees"], req["amounts"])],
                    "total_eth": "?", "max_fee_eth": "0.0001", "tags": [], "files": [], "notes": []}
            ans = self._ask(re, {"kind": "approve", "card": card, "wrong_tries": 0})
            if ans["kind"] == "cancel":
                return False, "declined", "declined", None
            if ans.get("secret") != "pw":
                return False, "wrong_password", "wrong password", None
            return True, "ok", f"sent {len(req['payees'])} payment(s)", {
                "txs": [{"payee_address": "0x" + "22" * 20, "status": "sent", "tx_hash": "0x" + "ab" * 32}]}
        if intent == "recurring":
            return True, "ok", "mandates created", {"mandates": []}
        return False, "bad_request", f"unknown intent {intent!r}", None
