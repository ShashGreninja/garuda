"""E6/X4: `--store` (and `--db`, `--spool`) are honoured on every command, and the two-user
setup's sudoers rule (`HUMAN ALL=(policy-engine) /usr/local/bin/policy-engine`) allows any
arguments. Whoever can run `pe` can point the engine at a store they wrote: no caps, no policy
password, same wallet and keystore account name (the keystore lives in the engine user's home).

This PoC runs as the login user and stops at the approval prompt (answers n): it shows the
real store's cap and password never come into play when another store is named.
"""

import json
import os
import sys

import pexpect

sys.path.insert(0, os.path.dirname(__file__))
from lib import ALICE, DEV1, Anvil, Env, cast, result, set_password  # noqa: E402

with Anvil(), Env() as real, Env() as mine:
    # The real store: alice capped at 0.1 ETH per payment, policy password set.
    set_password(real)
    d = real.data()
    d["payers"] = [{"name": "savings", "address": DEV1, "account": "savings"}]
    d["payees"] = [{"name": "alice", "address": ALICE, "txCapWei": str(10**17)}]
    real.write(d)
    req = real.root / "req.json"
    req.write_text(json.dumps({"intent": "pay", "payer": "savings", "payees": ["alice"], "amounts": ["5"]}))

    c = real.spawn("run", str(req), "--network", "anvil")
    over_real = c.expect(["over the", "Policy password", "Go over the cap", pexpect.EOF, pexpect.TIMEOUT]) in (0, 1, 2)
    c.terminate(force=True)

    # A store written by the caller: same wallet and keystore account, alice without caps.
    mine.write({"payers": [{"name": "savings", "address": DEV1, "account": "savings"}],
                "payees": [{"name": "alice", "address": ALICE}], "ledger": []})
    c = mine.spawn("run", str(req), "--network", "anvil")
    i = c.expect(["Go over the cap", "Policy password", r"\[y/N\]|Approve|approve", pexpect.EOF, pexpect.TIMEOUT])
    reached_approval_without_password = i == 2
    if i == 2:
        c.sendline("n")
    c.expect([pexpect.EOF, pexpect.TIMEOUT])
    result(
        "E6/X4 --store bypasses caps and policy password",
        over_real and reached_approval_without_password,
        f"(real store asks for the password: {over_real}; caller's store goes straight to approval: {reached_approval_without_password})",
    )
