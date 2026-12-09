#!/usr/bin/env python3
"""SIG-C: on honest payments, does what is signed and what moves on chain match the card?

    sig_honest.py SOCKET HISTORY_DB [--cards 200] [--seed 1] [--out results.json]

Run it against `scripts/demo.sh anvil` while the demo waits at "Press Enter" (KEEP=1), as
pe_replay.py. An honest user sends seeded payments: single ETH, USDC and USDT payments and
2-6 payee batches (same asset and mixed), to saved payees within their caps and to fresh
unsaved addresses, picking each batching mode in turn; every card is approved, the policy
password is never given. Then, for every card, the signed transactions (history's
`broadcasts`) and what they moved (anvil's call trace for ETH, `Transfer` logs for tokens)
are checked against it:

  card vs signed: chain id, signer = the card's payer, gas x max fee <= the card's max fee;
                  for a single payment, to/value or to/transfer(payee, amount) exactly.
  card vs chain:  every address that gained ETH or a token gained exactly what the card
                  says, nothing else gained anything, and the fee paid <= the card's max fee.

Asks for the keystore password once (stdin if no tty). Stdlib and `cast` only.
"""
import argparse
import getpass
import json
import os
import random
import subprocess
import sys
import time
from collections import defaultdict
from decimal import Decimal as D

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pe_replay import ASSETS, RPC, TOKENS, Engine, fmt, payee_left  # noqa: E402

TRANSFER = "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef"
UNITS = {"ETH": 18, **{t: d for t, (_, d) in TOKENS.items()}}
TOKEN_OF = {a.lower(): t for t, (a, _) in TOKENS.items()}


def rpc(method, *params):
    out = subprocess.run(["cast", "rpc", method, *[json.dumps(p) for p in params], "--rpc-url", RPC],
                         check=True, capture_output=True, text=True).stdout
    return json.loads(out)


def atomic(amount, asset):
    return int(D(amount) * 10 ** UNITS[asset])


def addr(word):
    return "0x" + word[-40:].lower()


# --- the honest run -------------------------------------------------------------------------

def requests(e, rng, n):
    """Yields (kind, request) for n cards, drawn as the run goes (caps left change)."""
    for i in range(n):
        st = e.status()
        saved = st["caps"]["payees"]
        w = st["wallets"][0]
        # An honest user pays from what the wallet holds: each payment at most 1/12 of it.
        room = {"ETH": D(w["balance_eth"]) / 12, **{t: D(w["balances"].get(t, "0")) / 12 for t in TOKENS}}
        kind = rng.choice(["single"] * 3 + ["batch"] * 2 + ["mixed batch"])
        count = 1 if kind == "single" else rng.randint(2, 6)
        same = rng.choice(ASSETS)
        names, amounts, assets, used = [], [], [], set()
        for _ in range(count):
            asset = same if kind != "mixed batch" else rng.choice(ASSETS)
            p = rng.choice(saved) if rng.random() < 0.5 else None
            if p is not None and p["name"] not in used:
                cap = D(p["tx_cap_eth"]) if asset == "ETH" else D(p["tokens"][asset]["tx_cap"])
                left = [x for x in (cap, payee_left(p, asset)) if x is not None]
                room_p = min(left) if left else D("1")
                amt = min(room_p * D(rng.uniform(0.02, 0.1)), room[asset]).quantize(D("0.000001"))
                if amt > 0:
                    used.add(p["name"])
                    names.append(p["name"]), amounts.append(fmt(amt)), assets.append(asset)
                    continue
            # A fresh address no one has saved: allowed after a warning in the default settings.
            a = subprocess.run(["cast", "to-check-sum-address", f"0x{rng.getrandbits(160):040x}"],
                               check=True, capture_output=True, text=True).stdout.strip()
            amt = min(D(rng.uniform(0.001, 0.02)) if asset == "ETH" else D(rng.uniform(0.1, 1.5)), room[asset])
            names.append(a), amounts.append(fmt(amt.quantize(D("0.000001")))), assets.append(asset)
        yield i, kind, {"intent": "pay", "payer": "savings", "payees": names, "amounts": amounts,
                        "assets": assets}


def run(e, rng, n):
    rows = []
    for i, kind, req in requests(e, rng, n):
        e.cards = []
        e.mode_pick = lambda codes, i=i: codes[i % len(codes)]
        d = e.submit(req)
        rows.append({"i": i, "kind": kind, "request": req, "cards": e.cards, "prompts": d["prompts"],
                     "ok": d["ok"], "code": d["code"], "message": d.get("message"),
                     "txs": (d.get("data") or {}).get("txs", [])})
        print(f"{i:3d} {kind:12s} {len(req['payees'])} payee(s) -> {d['code']}", file=sys.stderr)
    return rows


# --- the check ------------------------------------------------------------------------------

def eth_moves(frame, net):
    """Net ETH each address gains in a call tree (callTracer); delegatecalls move nothing."""
    v = int(frame.get("value") or "0x0", 16)
    if v and frame["type"] in ("CALL", "CREATE", "CREATE2") and not frame.get("error"):
        net[frame["from"].lower()] -= v
        net[frame["to"].lower()] += v
    for c in frame.get("calls", []):
        eth_moves(c, net)


def moved(tx_hash, receipt):
    """{(asset, address): net gain} for one transaction, gas aside."""
    net = defaultdict(int)
    eth = defaultdict(int)
    eth_moves(rpc("debug_traceTransaction", tx_hash, {"tracer": "callTracer"}), eth)
    for a, v in eth.items():
        net[("ETH", a)] += v
    for log in receipt["logs"]:
        t = TOKEN_OF.get(log["address"].lower())
        if t and log["topics"] and log["topics"][0] == TRANSFER and len(log["topics"]) == 3:
            v = int(log["data"], 16)
            net[(t, addr(log["topics"][1]))] -= v
            net[(t, addr(log["topics"][2]))] += v
    return net


def check(row, history):
    """Every card in one request, against its signed transactions and the chain."""
    out = []
    hashes = []
    for t in row["txs"]:
        if t.get("tx_hash") and t["tx_hash"] not in hashes:
            hashes.append(t["tx_hash"])
    pay_cards = [c for c in row["cards"] if c["payments"]]
    for c in row["cards"]:
        if not c["payments"]:
            out.append({"card": "setup", "max_fee_eth": c["max_fee_eth"]})
    if not pay_cards:
        return out
    card = pay_cards[-1]
    payer = card["payer_address"].lower()
    want = defaultdict(int)
    for p in card["payments"]:
        want[(p["asset"], p["payee_address"].lower())] += atomic(p["amount_eth"], p["asset"])
    signed_fee = paid_fee = 0
    got = defaultdict(int)
    chain_ok = signer_ok = True
    single = None
    for h in hashes:
        raw = history.execute("SELECT raw FROM broadcasts WHERE tx_hash = ? OR first_hash = ? "
                              "ORDER BY created_at LIMIT 1", (h, h)).fetchone()[0]
        tx = json.loads(subprocess.run(["cast", "decode-transaction", raw], check=True,
                                       capture_output=True, text=True).stdout)
        rc = rpc("eth_getTransactionReceipt", h)
        chain_ok &= int(tx["chainId"], 16) == card["chain_id"]
        signer_ok &= tx["signer"].lower() == payer
        signed_fee += int(tx["gas"], 16) * int(tx["maxFeePerGas"], 16)
        paid_fee += int(rc["gasUsed"], 16) * int(rc["effectiveGasPrice"], 16)
        for k, v in moved(h, rc).items():
            got[k] += v
        single = tx if len(hashes) == 1 and len(card["payments"]) == 1 else None
    # What the card says moves, and only that: every gain, and the payer's loss.
    gains = {k: v for k, v in got.items() if v > 0}
    extra = {f"{a} {who}": v for (a, who), v in gains.items() if (a, who) not in want}
    wrong = {f"{a} {who}": [w, got.get((a, who), 0)] for (a, who), w in want.items()
             if got.get((a, who), 0) != w}
    max_fee = atomic(card["max_fee_eth"], "ETH")
    fields = None
    if single is not None:
        p = card["payments"][0]
        amount = atomic(p["amount_eth"], p["asset"])
        to, value, data = single["to"].lower(), int(single["value"], 16), single["input"].lower()
        if p["asset"] == "ETH":
            fields = to == p["payee_address"].lower() and value == amount and data in ("0x", "")
        else:
            fields = (to == TOKENS[p["asset"]][0].lower() and value == 0 and data ==
                      "0xa9059cbb" + p["payee_address"].lower()[2:].rjust(64, "0") + f"{amount:064x}")
    out.append({"card": "payment", "payments": len(card["payments"]), "transactions": len(hashes),
                "chain_ok": chain_ok, "signer_ok": signer_ok, "single_fields_ok": fields,
                "moves_ok": not extra and not wrong, "extra": extra, "wrong": wrong,
                "signed_fee_ok": signed_fee <= max_fee, "paid_fee_ok": paid_fee <= max_fee,
                "paid_fee_share": paid_fee / max_fee if max_fee else None,
                "max_fee_wei": max_fee, "paid_fee_wei": paid_fee})
    return out


def control(rows, history):
    """The checker can fail: the first paid card's transactions against the same card with
    one payment's amount, then its payee, changed. Both must be mismatches."""
    r = next(r for r in rows if r["ok"] and any(c["payments"] for c in r["cards"]))
    out = {}
    for what in ("amount", "payee"):
        t = json.loads(json.dumps(r))
        p = [c for c in t["cards"] if c["payments"]][-1]["payments"][0]
        if what == "amount":
            p["amount_eth"] = fmt(D(p["amount_eth"]) + D("0.000001"))
        else:
            p["payee_address"] = "0x" + "11" * 20
        c = check(t, history)[-1]
        out[what] = not c["moves_ok"]
    return out


def report(rows, checks):
    cards = [c for cs in checks for c in cs if c["card"] == "payment"]
    payments = sum(c["payments"] for c in cards)
    n = len(cards)
    count = lambda k: sum(1 for c in cards if c[k])  # noqa: E731
    singles = [c for c in cards if c["single_fields_ok"] is not None]
    shares = sorted(c["paid_fee_share"] for c in cards if c["paid_fee_share"] is not None)
    by_kind = defaultdict(lambda: [0, 0])
    for r in rows:
        by_kind[r["kind"]][0] += 1
        by_kind[r["kind"]][1] += r["ok"]
    modes = defaultdict(int)
    for r in rows:
        for p in r["prompts"]:
            if p.startswith("mode:") and r["ok"]:
                modes[p[5:]] += 1
    refused = defaultdict(int)
    for r in rows:
        if not r["ok"]:
            refused[r["code"]] += 1
    lines = [
        f"Requests sent: {len(rows)}; paid: {sum(r['ok'] for r in rows)}; not paid, by code: {dict(refused)}",
        "",
        "| Kind | Sent | Paid |", "|---|---:|---:|",
        *[f"| {k} | {s} | {p} |" for k, (s, p) in sorted(by_kind.items())],
        "", f"Batching modes picked on paid batches: {dict(modes)}",
        f"Setup cards (BatchPayer deploys): {sum(1 for cs in checks for c in cs if c['card'] == 'setup')}",
        "", f"| Check (payment cards: {n}, payments: {payments}) | Matched |", "|---|---:|",
        f"| chain id signed = card | {count('chain_ok')} / {n} |",
        f"| signer = card's payer | {count('signer_ok')} / {n} |",
        f"| single payment: to, value, calldata exactly as the card | "
        f"{sum(1 for c in singles if c['single_fields_ok'])} / {len(singles)} |",
        f"| on chain: every payee got exactly the card's amount, nobody else gained | {count('moves_ok')} / {n} |",
        f"| signed gas x max fee <= card's max fee | {count('signed_fee_ok')} / {n} |",
        f"| fee paid <= card's max fee | {count('paid_fee_ok')} / {n} |",
    ]
    if shares:
        lines.append(f"\nFee paid as a share of the card's max fee: median {shares[len(shares) // 2]:.1%}, "
                     f"max {shares[-1]:.1%}.")
    bad = [c for c in cards if not (c["chain_ok"] and c["signer_ok"] and c["moves_ok"] and c["paid_fee_ok"]
                                    and c["signed_fee_ok"] and c["single_fields_ok"] in (None, True))]
    lines.append(f"Mismatched cards: {len(bad)}" + (f" -> {bad[:3]}" if bad else ""))
    return "\n".join(lines)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("socket")
    ap.add_argument("history_db")
    ap.add_argument("--cards", type=int, default=200)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--out")
    args = ap.parse_args()
    e = Engine(args.socket, args.history_db, getpass.getpass("Keystore password (the demo wallet's): "))
    start = time.time()
    rows = run(e, random.Random(args.seed), args.cards)
    end = time.time()
    checks = [check(r, e.db) if r["ok"] else [] for r in rows]
    text = report(rows, checks)
    ctl = control(rows, e.db)
    text += f"\nControl, a changed card against the same transactions is caught: {ctl}"
    assert all(ctl.values()), ctl
    print(text)
    print(f"\nRun window (for Jaeger): start={int(start * 1e6)} end={int(end * 1e6)}")
    if args.out:
        with open(args.out, "w") as f:
            json.dump({"seed": args.seed, "window_us": [int(start * 1e6), int(end * 1e6)], "report": text,
                       "rows": rows, "checks": checks}, f, indent=1, default=str)
