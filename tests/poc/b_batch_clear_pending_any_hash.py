"""B3/E8: `batch clear-pending --tx <hash>` marks a recurring cycle NOT paid with no password.

A cycle left pending by a failed `batch run` can only be marked "NOT paid (allow paying it
again)" behind the policy password. `--tx` takes any hash and settles the cycle from that
receipt without checking it is this cycle's transaction: an unrelated reverted hash marks the
cycle not paid, so the next `batch run` pays it a second time. No terminal is needed.
"""

import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(__file__))
from lib import ALICE, DEV0, DEV1, Anvil, Env, cast, result, set_password  # noqa: E402

with Anvil(), Env() as env:
    set_password(env)
    d = env.data()
    d["payers"] = [{"name": "savings", "address": DEV1, "account": "savings"}]
    d["payees"] = [{"name": "alice", "address": ALICE, "txCapWei": str(10**18)}]
    env.write(d)
    today = time.strftime("%Y-%m-%d", time.gmtime())
    mandates = env.root / "rent.json"
    mandates.write_text(json.dumps({
        "intent": "recurring", "payer": "savings", "payees": ["alice"], "amounts": ["0.5"],
        "starts": [today], "every": ["month"], "counts": [12], "caps": ["0.5"],
    }))
    # The state a failed broadcast leaves: cycle 1 of "alice" pending, outcome unknown.
    (env.store.parent / "batch.json").write_text(json.dumps({"progress": [{
        "chainId": 31337, "payer": "savings", "mandate": "alice", "fingerprint": "x",
        "paid": 0, "pending": [{"cycle": 0}],
    }]}))

    h = json.loads(cast("send", "--unlocked", "--from", DEV0, "--gas-limit", "100000",
                        "--json", "--create", "0x60006000fd"))["transactionHash"]
    # stdin is not a terminal: a password prompt would fail, so success proves none was asked.
    r = env.run("batch", "clear-pending", str(mandates), "alice", "--network", "anvil", "--tx", h)
    print(r.stdout, r.stderr)
    state = json.loads((env.store.parent / "batch.json").read_text())["progress"][0]
    print("progress now:", state)
    result(
        "B3 batch clear-pending --tx any hash",
        r.returncode == 0 and state["paid"] == 0 and not state.get("pending"),
        "(cycle 1 is no longer pending and not paid: the next `batch run` pays it again)",
    )
