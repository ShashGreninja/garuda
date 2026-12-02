#!/usr/bin/env python3
"""Seeds a demo engine through its socket: the wallet `savings`, three payees with caps, tags,
links, USDC and USDT caps (set with the ETH ones) and (on anvil) a payment history in ETH and USDT. Used by demo.sh;
stdlib only.

    seed.py SOCKET KEYSTORE anvil|sepolia|ephemery|hoodi

Asks for the policy and keystore passwords once and answers the engine's prompts with them, as
the wallet would. Nothing is logged or written; the passwords live only in this process.
"""
import datetime
import getpass
import json
import os
import socket
import sys
import time

SOCK, KEYSTORE, NETWORK = sys.argv[1:4]
# Anvil's well-known dev accounts 1-3 unless set: test-only addresses on any testnet.
RAHUL = os.environ.get("RAHUL", "0x70997970C51812dc3A010C7d01b50e0d17dc79C8")
ANSHIKA = os.environ.get("ANSHIKA", "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC")
PARTH = os.environ.get("PARTH", "0x90F79bf6EB2c4f870365E785982E1f101E93b906")
KABIR = os.environ.get("KABIR", "0x15d34AAf54267DB7D7c367839AAf71A00a2C6A65")
# A one-off address, never saved (anvil dev account 5).
STRANGER = os.environ.get("STRANGER", "0x9965507D1a55bcC2695C58ba16FB37d819B0A4dc")

policy = getpass.getpass("Policy password (the one you just set): ")
keystore = getpass.getpass("Keystore password (the demo wallet's): ")
# The keystore file's JSON, still encrypted: the answer to the engine's `keystore_file` prompt.
with open(KEYSTORE) as f:
    keystore_json = json.load(f)

s = socket.socket(socket.AF_UNIX)
s.connect(SOCK)
r = s.makefile("r")
n = 0


def call(msg, tags=None):
    """Sends one message and answers its prompts until `done`; returns the done. `tags`: the
    tag to set on the card per payment (None leaves the card's default), as a user would."""
    global n
    n += 1
    msg["id"] = f"seed{n}"
    s.sendall((json.dumps(msg) + "\n").encode())
    while True:
        m = json.loads(r.readline())
        if m["type"] in ("done", "ready"):
            return m
        p = m["prompt"]
        if p.get("wrong_tries"):
            sys.exit("a password was wrong; run the demo again")
        edits = [{"payment": i, "tag": t, "link": False}
                 for i, t in enumerate(tags or []) if t is not None]
        answer = {
            "approve": {"kind": "approve", "secret": keystore, "tags": edits},
            "keystore_password": {"kind": "secret", "secret": keystore},
            "keystore_file": {"kind": "keystore", "keystore": keystore_json},
            "password": {"kind": "secret", "secret": policy},
            "confirm": {"kind": "yes"},
            "stuck": {"kind": "choice", "choice": "wait"},
        }.get(p["kind"])
        if p["kind"] == "mode":
            options = {option["code"] for option in p["options"]}
            requested = msg.get("request", {}).get("method")
            choice = next((code for code in (requested, p.get("saved"), "B", "7702")
                           if code in options), None)
            if choice is not None:
                answer = {"kind": "choice", "choice": choice, "remember": False}
        if answer is None:
            sys.exit(f"unexpected prompt {p['kind']}")
        n += 1
        s.sendall((json.dumps({"type": "answer", "id": f"seed{n}", "re": m["id"],
                               "answer": answer}) + "\n").encode())


def step(what, msg, must=True, tags=None):
    d = call(msg, tags)
    print(f"  {what}: {d['code']}" + ("" if d["ok"] else f" ({d['message']})"))
    if must and not d["ok"]:
        sys.exit("seeding stopped")
    return d


def submit(prompt, request, must=True):
    request["requested_at"] = int(time.time())
    request["meta"] = {"102": "seed", "105": prompt}
    return step(prompt, {"type": "submit", "request": request}, must, request.get("tags"))


if call({"type": "hello", "version": 2})["type"] != "ready":
    sys.exit("this engine speaks another protocol version")
print("Seeding the demo engine:")
# Every change is a `submit` intent (D135): the engine asks for the passwords as for the wallet.
submit("add wallet savings", {"intent": "wallet", "action": "add", "name": "savings"})
submit("allow reads", {"intent": "settings", "action": "allow_reads"})
submit("add rahul, anshika and parth with caps, and my usual tags", {
    "intent": "directory", "changes": [
        {"change": "payee_add", "name": "rahul", "address": RAHUL, "tx_cap": "0.5", "weekly_cap": "1",
         "usdc_tx_cap": "500", "usdc_weekly_cap": "1000", "usdt_tx_cap": "500", "usdt_weekly_cap": "1000"},
        {"change": "payee_add", "name": "anshika", "address": ANSHIKA, "tx_cap": "0.2", "weekly_cap": "0.4",
         "usdc_tx_cap": "200", "usdc_weekly_cap": "400", "usdt_tx_cap": "200", "usdt_weekly_cap": "400"},
        {"change": "payee_add", "name": "parth", "address": PARTH, "tx_cap": "0.05", "weekly_cap": "0.1",
         "usdc_tx_cap": "50", "usdc_weekly_cap": "100", "usdt_tx_cap": "50", "usdt_weekly_cap": "100"},
        {"change": "payee_add", "name": "kabir", "address": KABIR, "tx_cap": "0.1", "weekly_cap": "0.5",
         "usdc_tx_cap": "100", "usdc_weekly_cap": "500", "usdt_tx_cap": "25", "usdt_weekly_cap": "100"},
        {"change": "tag_add", "name": "rent"},
        {"change": "tag_add", "name": "food"},
        {"change": "tag_add", "name": "travel"},
        {"change": "tag_add", "name": "gifts"},
        {"change": "tag_add", "name": "utilities"},
        {"change": "tag_add", "name": "subscriptions"},
        {"change": "tag_link", "payee": "rahul", "tag": "rent"},
        {"change": "tag_link", "payee": "parth", "tag": "food"},
    ]})


def pay(prompt, payees, amounts, tags):
    return submit(prompt, {"intent": "pay", "payer": "savings", "payees": payees,
                           "amounts": amounts, "tags": tags})


if NETWORK != "anvil":
    d = pay("pay rahul 0.0001 for rent", ["rahul"], ["0.0001"], ["rent"])
    print(f"  {NETWORK} transaction: {d['data']['txs'][0]['tx_hash']}")
else:
    pay("pay rahul 0.4 for this month's rent", ["rahul"], ["0.4"], ["rent"])
    pay("split dinner with anshika, 0.05", ["anshika"], ["0.05"], ["food"])
    pay("parth's share of the pizza, 0.02", ["parth"], ["0.02"], [None])
    # Several payees: the first batch deploys the wallet's BatchPayer on its own card.
    pay("0.1 to anshika for the cab and 0.03 to parth for snacks",
        ["anshika", "parth"], ["0.1", "0.03"], ["travel", "food"])
    pay("electricity bill to rahul, 0.05", ["rahul"], ["0.05"], ["utilities"])
    pay("rahul paid the wifi, send him 0.03", ["rahul"], ["0.03"], ["utilities"])
    pay("coffee with anshika 0.01", ["anshika"], ["0.01"], ["food"])
    pay("anshika's birthday present 0.03", ["anshika"], ["0.03"], ["gifts"])
    pay("kabir booked the train, 0.06", ["kabir"], ["0.06"], ["travel"])
    pay("kabir 0.04 for groceries", ["kabir"], ["0.04"], ["food"])
    # Over kabir's 0.1 per-payment cap: the policy password allows it (an overridden row).
    pay("kabir 0.15 for the concert tickets", ["kabir"], ["0.15"], ["gifts"])
    pay("streaming split, rahul 0.02 and kabir 0.02",
        ["rahul", "kabir"], ["0.02", "0.02"], ["subscriptions", "subscriptions"])
    pay("trip fuel: rahul 0.05, anshika 0.02, kabir 0.03",
        ["rahul", "anshika", "kabir"], ["0.05", "0.02", "0.03"], ["travel", "travel", "travel"])
    # USDT (D188): demo.sh minted test USDT to the wallet; gas is still ETH.
    submit("pay kabir 20 dollars in usdt for dinner", {
        "intent": "pay", "payer": "savings", "payees": ["kabir"], "amounts": ["20"],
        "assets": ["USDT"], "tags": ["food"]})
    submit("rahul 12.5 usdt and anshika 7.5 usdt for the movie", {
        "intent": "pay", "payer": "savings", "payees": ["rahul", "anshika"], "amounts": ["12.5", "7.5"],
        "assets": ["USDT", "USDT"], "tags": ["gifts", "gifts"]})
    # Not a saved payee: paid once after a warning, never saved.
    pay(f"send 0.01 to {STRANGER} for the raffle", [STRANGER], ["0.01"], ["gifts"])
    pay("parth's half of the cab, 0.01", ["parth"], ["0.01"], ["travel"])
    today = datetime.datetime.now(datetime.timezone.utc).date().isoformat()
    submit("every week pay anshika 0.01 for the gym, 4 times", {
        "intent": "recurring", "payer": "savings", "payees": ["anshika"], "amounts": ["0.01"],
        "starts": [today], "every": ["week"], "counts": [4], "caps": ["0.01"]}, must=False)
    # Paid by the engine from a deposit: its first cycle is due today and lands in history.
    submit("every day pay kabir 0.01 for the gym locker, 3 times, from a deposit", {
        "intent": "recurring", "payer": "savings", "payees": ["kabir"], "amounts": ["0.01"],
        "starts": [today], "every": ["day"], "counts": [3], "caps": ["0.01"],
        "method": "batch_payer"}, must=False)
    # Reconciling runs the deposit's autopay now instead of within 5 minutes.
    submit("pay what is due now", {"intent": "tx_control", "action": "clear_pending"}, must=False)
    submit("swap 0.1 eth to usdc", {"intent": "swap", "payer": "savings", "sell": "ETH",
                                    "buy": "USDC", "exact": "sell", "amount": "0.1"}, must=False)
print("Done.")
