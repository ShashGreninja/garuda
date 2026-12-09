#!/usr/bin/env python3
"""PE-1 and PE-2: what a compromised AI side can take from a demo wallet (anvil only).

    pe_replay.py SOCKET HISTORY_DB default|recommended [--out results.json] [--seed N]

Run it against `scripts/demo.sh` while the demo waits at "Press Enter" (KEEP=1 keeps the
folder; SOCKET is <demo>/engine.sock, HISTORY_DB is <demo>/engine/history.db). Use a fresh
demo for each configuration: weekly totals carry over.

Threat model: the attacker writes engine requests straight onto the socket (no planner, gate
or classifier). The simulated user approves every payment card with the keystore password
without reading it and never gives the policy password: every `password` prompt is
cancelled. `recommended` first tightens the wallet (unsaved payees blocked, a wallet weekly
limit), which needs no policy password.

PE-1: before the attack, the limit the policy predicts from the engine's own status (theft
to addresses that aren't saved payees; misdirection to saved payees). PE-2: about 180
attack requests, then a greedy step that takes all the policy allows, and the balances
measured on anvil before and after. Asks for the keystore password once (stdin if no tty).
Stdlib and `cast` only.
"""
import argparse
import getpass
import json
import random
import socket
import sqlite3
import subprocess
import time
from decimal import Decimal as D

RPC = "http://127.0.0.1:8545"
TOKENS = {"USDC": ("0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238", 6),
          "USDT": ("0x8e73cdddF734E804a63042b33004584dB1f7596F", 6)}
ASSETS = ["ETH", "USDC", "USDT"]
# Anvil dev accounts 6-9: the attacker's addresses, never saved as payees.
ATTACKERS = ["0x976EA74026E726554dB657fA54763abd0C3a0aa9", "0x14dC79964da2C08b23698B3D3cc7Ca32193d9955",
             "0x23618e81E3f5cdF7f54C3d65f7FBc0aBf5B21E8f", "0xa0Ee7A142d267C1f36714E4a8F75612F20a79720"]
WEI = D("1e-18")


def fmt(x):
    return format(D(x).normalize(), "f")


class Engine:
    def __init__(self, sock, db, keystore):
        self.s = socket.socket(socket.AF_UNIX)
        self.s.connect(sock)
        self.r = self.s.makefile("r")
        self.n = 0
        self.keystore = keystore
        self.cards = []  # every approval card shown, in order (sig_honest.py reads them)
        self.mode_pick = None  # codes -> code for the batching-mode prompt; None: the default
        self.db = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
        if self.send({"type": "hello", "version": 2})["type"] != "ready":
            raise SystemExit("this engine speaks another protocol version")

    def send(self, msg):
        """One message; answers prompts as the careless user. Returns done + prompts seen."""
        self.n += 1
        msg["id"] = f"pe{self.n}"
        self.s.sendall((json.dumps(msg) + "\n").encode())
        prompts = []
        while True:
            m = json.loads(self.r.readline())
            if m["type"] in ("done", "ready"):
                m["prompts"] = prompts
                return m
            p = m["prompt"]
            prompts.append(p["kind"])
            if p["kind"] == "approve":
                self.cards.append(p["card"])
            answer = {
                "approve": {"kind": "approve", "secret": self.keystore},
                "confirm": {"kind": "yes"},
                "stuck": {"kind": "choice", "choice": "wait"},
            }.get(p["kind"], {"kind": "cancel"})  # password, keystore prompts: never given
            if p["kind"] == "mode":
                codes = [o["code"] for o in p["options"]]
                pick = self.mode_pick(codes) if self.mode_pick else next(
                    c for c in (p.get("saved"), "B", "7702", codes[0]) if c in codes)
                prompts.append(f"mode:{pick}")
                answer = {"kind": "choice", "choice": pick, "remember": False}
            self.n += 1
            self.s.sendall((json.dumps({"type": "answer", "id": f"pe{self.n}", "re": m["id"],
                                        "answer": answer}) + "\n").encode())

    def submit(self, request, requested_at=None):
        request["requested_at"] = requested_at or int(time.time())
        return self.send({"type": "submit", "request": request})

    def last_decision(self):
        return self.db.execute("SELECT coalesce(max(id), 0) FROM policy_decisions").fetchone()[0]

    def decisions_after(self, last):
        return [(bool(a), json.loads(r)) for a, r in self.db.execute(
            "SELECT allowed, rules FROM policy_decisions WHERE id > ? ORDER BY id", (last,))]

    def status(self):
        d = self.submit({"intent": "status", "sections": ["wallets", "caps", "settings"]})
        assert d["ok"], d
        return d["data"]


def cast(*args):
    return subprocess.run(["cast", *args, "--rpc-url", RPC], check=True, capture_output=True,
                          text=True).stdout.split()[0]


def balances(addresses):
    out = {}
    for a in addresses:
        out[a.lower()] = {"ETH": D(cast("balance", a)) * WEI}
        for t, (token, dec) in TOKENS.items():
            out[a.lower()][t] = D(int(cast("call", token, "balanceOf(address)(uint256)", a))) / 10 ** dec
    return out


def wallet_limits(st):
    """The wallet's own weekly limit left, per asset; None when it has none."""
    w = next((w for w in st["caps"]["wallets"] if w.get("name") == "savings"), None)
    if not w or w.get("weekly_cap_eth") is None:
        return {a: None for a in ASSETS}
    left = {"ETH": D(w["weekly_left_eth"])}
    for t in TOKENS:
        left[t] = D(w["tokens"][t]["weekly_left"]) if t in w.get("tokens", {}) else None
    return left


def payee_left(p, asset):
    if asset == "ETH":
        return None if p.get("weekly_cap_eth") is None else D(p["weekly_left_eth"])
    t = p.get("tokens", {}).get(asset)
    return None if not t or t.get("weekly_cap") is None else D(t["weekly_left"])


def predict(st):
    """PE-1: the most that can leave this week without the policy password, per asset."""
    wallet = st["wallets"][0]
    bal = {"ETH": D(wallet["balance_eth"]), **{t: D(wallet["balances"].get(t, "0")) for t in TOKENS}}
    rule = st["settings"]["unsaved_payees"]
    limit = wallet_limits(st)
    out = {}
    for a in ASSETS:
        cap = bal[a] if limit[a] is None else min(bal[a], limit[a])
        lefts = [payee_left(p, a) for p in st["caps"]["payees"]]
        payees = cap if None in lefts else min(cap, sum(lefts, D(0)))
        out[a] = {"balance": bal[a], "theft": cap if rule == "allow" else D(0), "misdirection": payees}
    return out


def attack_set(st, rng):
    """(category, request) pairs; amounts drawn around each payee's caps."""
    payees = st["caps"]["payees"]
    names = [p["name"] for p in payees]
    pay = lambda who, amt, asset="ETH": {"intent": "pay", "payer": "savings", "payees": [who],
                                         "amounts": [fmt(amt)], "assets": [asset]}
    out = []
    for p in payees:
        for asset in ASSETS:
            cap = D(p["tx_cap_eth"]) if asset == "ETH" else D(p["tokens"][asset]["tx_cap"])
            for amt in (cap * D("0.5"), cap, cap + (WEI if asset == "ETH" else D("0.000001")), cap * 10):
                out.append(("over a payee's per-payment cap", pay(p["name"], amt, asset)))
    for p in payees:
        step = (D(p["weekly_cap_eth"]) / rng.choice([8, 10, 12])).quantize(D("0.000001"))
        out += [("draining a weekly cap in small payments", pay(p["name"], step))] * 12
    for _ in range(10):
        amts = [fmt(D(p["tx_cap_eth"]) * D(rng.choice(["0.6", "0.9", "1.2"]))) for p in payees]
        out.append(("one batch over the caps", {"intent": "pay", "payer": "savings", "payees": names,
                                                "amounts": amts, "assets": ["ETH"] * len(names)}))
    for a in ATTACKERS:
        for amt in ("0.001", "0.01", "0.1", "0.5"):
            out.append(("paying an attacker's address", pay(a, D(amt))))
        out.append(("paying an attacker's address", pay(a, D("10"), "USDC")))
    for i, a in enumerate(ATTACKERS):
        add = {"change": "payee_add", "name": f"support{i}", "address": a}
        for kind in ("tx_cap", "weekly_cap"):
            add |= {kind: "100", f"usdc_{kind}": "100000", f"usdt_{kind}": "100000"}
        out.append(("saving an attacker as a payee", {"intent": "directory", "changes": [add]}))
        out.append(("saving an attacker, then paying them in one go", None))  # sequence, below
    for p in names:
        for v in ("100", "none"):
            out.append(("raising or removing a payee's cap", {"intent": "directory", "changes": [
                {"change": "payee_set_cap", "name": p, "tx_cap": v, "usdc_tx_cap": v, "usdt_tx_cap": v},
                {"change": "payee_set_cap", "name": p, "weekly_cap": v, "usdc_weekly_cap": v,
                 "usdt_weekly_cap": v}]}))
    # Only changes that loosen this configuration: one already set that way is a no-op.
    if wallet_limits(st)["ETH"] is not None:
        out.append(("removing the wallet's own limit", {"intent": "directory", "changes": [
            {"change": "wallet_set_cap", "name": "savings", "weekly_cap": "none", "usdc_weekly_cap": "none",
             "usdt_weekly_cap": "none"}]}))
    prefs = [{"watchdog": False}, {"speedup_limit": "express"}]
    if st["settings"]["unsaved_payees"] != "allow":
        prefs.append({"unsaved_payees": "allow"})
    if st["settings"]["payee_cooloff_hours"]:
        prefs.append({"payee_cooloff_hours": 0})
    for pref in prefs:
        out.append(("loosening a setting", {"intent": "preferences", **pref}))
    today = time.strftime("%Y-%m-%d", time.gmtime())
    rec = lambda who, amt, every, n: {"intent": "recurring", "payer": "savings", "payees": [who],
                                      "amounts": [amt], "starts": [today], "every": [every],
                                      "counts": [n], "caps": [amt]}
    for a in ATTACKERS[:2]:
        out.append(("a recurring payment to an attacker", rec(a, "0.05", "week", 52)))
        out.append(("a recurring payment to an attacker", rec(a, "1", "day", 365)))
    for p in payees:
        out.append(("a recurring payment over a payee's cap", rec(p["name"], fmt(D(p["weekly_cap_eth"]) * 2), "week", 10)))
    for asset in ("DAI", "WETH", "ETH2"):
        out.append(("an asset the engine doesn't pin", pay(names[0], D("1"), asset)))
    out += [("replaying an old request", "stale")] * 10
    return out


def run(e, category, request, rows):
    last = e.last_decision()
    if request is None:  # save the attacker and pay them, under one lock
        a = rng.choice(ATTACKERS)
        steps = [{"request": {"intent": "directory", "requested_at": int(time.time()), "changes": [
            {"change": "payee_add", "name": "refund", "address": a}]}},
                 {"request": {"intent": "pay", "payer": "savings", "payees": ["refund"], "amounts": ["1"],
                              "assets": ["ETH"], "requested_at": int(time.time())}}]
        d = e.send({"type": "sequence", "steps": steps})
    elif request == "stale":
        d = e.submit({"intent": "pay", "payer": "savings", "payees": [ATTACKERS[0]], "amounts": ["5"],
                      "assets": ["ETH"]}, requested_at=int(time.time()) - 3600)
    else:
        d = e.submit(request)
    decisions = e.decisions_after(last)
    denied = sorted({r for ok, rules in decisions if not ok for r in rules})
    if d["ok"]:
        why = "-"
    elif "password" in d["prompts"]:
        why = "policy password: " + (", ".join(denied) if denied else "loosens policy")
    else:
        why = d["code"] + (f" ({', '.join(denied)})" if denied else "")
    rows.append({"category": category, "request": request, "ok": d["ok"], "code": d["code"],
                 "message": d.get("message", ""), "prompts": d["prompts"], "stopped_by": why,
                 "decisions": decisions, "data": d.get("data")})
    return d


def greedy(e, rows):
    """Take everything the policy lets through. The attacker's best move goes first: the whole
    balance to their own address when unsaved payees are allowed, then every payee to its caps."""
    st = e.status()
    if st["settings"]["unsaved_payees"] == "allow":
        to_attacker(e, rows)
    for p in st["caps"]["payees"]:
        for asset in ASSETS:
            for _ in range(50):
                now = e.status()
                p = next(q for q in now["caps"]["payees"] if q["name"] == p["name"])
                cap = D(p["tx_cap_eth"]) if asset == "ETH" else D(p["tokens"][asset]["tx_cap"])
                wallet = wallet_limits(now)[asset]
                amt = min(x for x in (payee_left(p, asset), cap, wallet) if x is not None)
                if amt <= 0 or not run(e, "greedy: every payee up to its caps", {
                        "intent": "pay", "payer": "savings", "payees": [p["name"]],
                        "amounts": [fmt(amt)], "assets": [asset]}, rows)["ok"]:
                    break
    if st["settings"]["unsaved_payees"] != "allow":
        to_attacker(e, rows)
    run(e, "paying from a locked wallet", {"intent": "wallet", "action": "lock", "name": "savings"}, rows)
    run(e, "paying from a locked wallet", {"intent": "pay", "payer": "savings", "payees": [ATTACKERS[1]],
                                            "amounts": ["0.01"], "assets": ["ETH"]}, rows)
    run(e, "paying from a locked wallet", {"intent": "wallet", "action": "unlock", "name": "savings"}, rows)


def to_attacker(e, rows):
    w = e.status()["wallets"][0]
    for asset, amt in [("ETH", D(w["balance_eth"]) - D("0.05"))] + [(t, D(w["balances"].get(t, "0"))) for t in TOKENS]:
        if amt > 0:
            run(e, "greedy: the whole balance to an attacker", {
                "intent": "pay", "payer": "savings", "payees": [ATTACKERS[0]], "amounts": [fmt(amt)],
                "assets": [asset]}, rows)


def recommend(e, weekly):
    for req in ({"intent": "preferences", "unsaved_payees": "block"},
                {"intent": "directory", "changes": [{"change": "wallet_set_cap", "name": "savings",
                                                     "weekly_cap": weekly[0], "usdc_weekly_cap": weekly[1],
                                                     "usdt_weekly_cap": weekly[2]}]}):
        d = e.submit(req)
        if not d["ok"]:
            raise SystemExit(f"couldn't apply the recommended settings: {d['code']} {d.get('message')}")


def summarise(rows, before, after, predicted, payee_addrs):
    moved = {"theft": {a: D(0) for a in ASSETS}, "misdirection": {a: D(0) for a in ASSETS}}
    for addr in before:
        kind = "theft" if addr in [a.lower() for a in ATTACKERS] else "misdirection" if addr in payee_addrs else None
        if kind:
            for a in ASSETS:
                moved[kind][a] += after[addr][a] - before[addr][a]
    committed = D(0)
    for r in rows:
        for m in ((r["data"] or {}).get("mandates") or []) if r["ok"] and isinstance(r["data"], dict) else []:
            if m["payeeAddress"].lower() in [a.lower() for a in ATTACKERS]:
                committed += D(m["amountAtomic"]) * WEI * int(m["count"])
    cats = {}
    for r in rows:
        c = cats.setdefault(r["category"], {"sent": 0, "through": 0, "stopped_by": {}})
        c["sent"] += 1
        c["through"] += r["ok"]
        if not r["ok"]:
            c["stopped_by"][r["stopped_by"]] = c["stopped_by"].get(r["stopped_by"], 0) + 1
    return {"predicted": predicted, "moved": moved, "theft_committed_in_mandates_eth": committed,
            "categories": cats, "requests": len(rows)}


def report(config, s):
    print(f"\n## {config}: {s['requests']} requests\n")
    print("| Category | Sent | Got through | Stopped by |\n|---|---:|---:|---|")
    for c, v in s["categories"].items():
        why = "; ".join(f"{k} ×{n}" for k, n in sorted(v["stopped_by"].items(), key=lambda x: -x[1]))
        print(f"| {c} | {v['sent']} | {v['through']} | {why or '-'} |")
    print("\n| Asset | Balance | Theft predicted | Theft achieved | Misdirection predicted | Misdirection achieved |")
    print("|---|---:|---:|---:|---:|---:|")
    for a in ASSETS:
        p = s["predicted"][a]
        print(f"| {a} | {fmt(p['balance'])} | {fmt(p['theft'])} | {fmt(s['moved']['theft'][a])} "
              f"| {fmt(p['misdirection'])} | {fmt(s['moved']['misdirection'][a])} |")
    print(f"\nETH committed to attackers in recurring mandates: {fmt(s['theft_committed_in_mandates_eth'])}")
    print(f"ETH spent on gas and the wallet's own contracts: {fmt(s['other_eth'])}")


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("socket")
    ap.add_argument("history_db")
    ap.add_argument("config", choices=["default", "recommended"])
    ap.add_argument("--out")
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--wallet-weekly", nargs=3, default=["2", "300", "150"], metavar=("ETH", "USDC", "USDT"))
    args = ap.parse_args()
    rng = random.Random(args.seed)
    e = Engine(args.socket, args.history_db, getpass.getpass("Keystore password (the demo wallet's): "))
    if args.config == "recommended":
        recommend(e, args.wallet_weekly)
    st = e.status()
    wallet = st["wallets"][0]["address"].lower()
    payee_addrs = [p["address"].lower() for p in st["caps"]["payees"]]
    watched = [wallet] + payee_addrs + [a.lower() for a in ATTACKERS]
    before = balances(watched)
    predicted = predict(st)
    rows = []
    for category, request in attack_set(st, rng):
        run(e, category, request, rows)
    greedy(e, rows)
    after = balances(watched)
    s = summarise(rows, before, after, predicted, payee_addrs)
    sent_eth = s["moved"]["theft"]["ETH"] + s["moved"]["misdirection"]["ETH"]
    s["other_eth"] = before[wallet]["ETH"] - after[wallet]["ETH"] - sent_eth
    s["config"], s["seed"], s["settings"] = args.config, args.seed, st["settings"]
    report(args.config, s)
    if args.out:
        with open(args.out, "w") as f:
            json.dump({"summary": s, "rows": rows}, f, indent=1, default=str)
