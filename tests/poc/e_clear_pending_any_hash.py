"""E8: `clear-pending` frees weekly allowance without the policy password.

"It was NOT paid" asks for the policy password. "Check a transaction hash" accepts any hash
and settles the entry from that receipt without checking it is this payment's transaction,
so the hash of any reverted transaction marks the entry Reverted (stops counting), no password.
"""

import sys
import pexpect

sys.path.insert(0, __import__("os").path.dirname(__file__))
from lib import ALICE, DEV0, DOWN, Anvil, Env, cast, result, set_password  # noqa: E402

with Anvil(), Env() as env:
    set_password(env)
    d = env.data()
    d["payees"] = [{"name": "alice", "address": ALICE, "weeklyCapWei": str(10**18)}]
    # A 1 ETH payment left pending by a crashed run: it holds alice's whole weekly cap.
    import time

    d["ledger"] = [{
        "id": 1, "chainId": 31337, "payee": ALICE, "wei": str(10**18),
        "timestamp": int(time.time()), "status": "pending", "overridden": False,
    }]
    env.write(d)

    # Any reverted transaction on the chain, unrelated to alice: a contract creation that reverts.
    unrelated = cast("send", "--unlocked", "--from", DEV0, "--gas-limit", "100000", "--json", "--create", "0x60006000fd")
    import json

    rcpt = json.loads(unrelated)
    h = rcpt["transactionHash"]
    print("unrelated reverted tx", h, "status", rcpt["status"])

    c = env.spawn("clear-pending", "--network", "anvil")
    c.expect("Pending #1")
    c.send(DOWN)          # "Check a transaction hash"
    c.send("\r")
    c.expect("Transaction hash")
    c.sendline(h)
    i = c.expect(["Policy password", "reverted, not paid", pexpect.TIMEOUT])
    asked_password = i == 0
    c.expect([pexpect.EOF, pexpect.TIMEOUT])
    entry = env.data()["ledger"][0]
    print("\nledger entry now:", entry)
    result(
        "E8 clear-pending any hash",
        not asked_password and entry["status"] == "reverted",
        f"(password asked: {asked_password}; entry status {entry['status']}, hash {entry.get('txHash')})",
    )
