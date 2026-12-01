"""Shared helpers for the L1-L3 correctness tests (amounts, caps, names)."""
import datetime
import os
from pathlib import Path

import harness.sandbox

# Re-test of a proposed fix: L13_PE_BIN=<a policy-engine built from a patched scratch copy>
# makes every sandbox in these tests run that daemon instead of the repo's.
if os.environ.get("L13_PE_BIN"):
    harness.sandbox.PE_BIN = Path(os.environ["L13_PE_BIN"])

STRANGER2 = "0xa0Ee7A142d267C1f36714E4a8F75612F20a79720"   # anvil dev account 9, never saved


def today():
    return datetime.datetime.now(datetime.timezone.utc).date().isoformat()


def mandate(c, payee, count, amount="0.01", every="day", cap=None):
    """A 7702 mandate from `savings` (the harness picks the first `mode` option, 7702)."""
    r = c.submit({"intent": "recurring", "payer": "savings", "payees": [payee], "amounts": [amount],
                  "starts": [today()], "every": [every], "counts": [count], "caps": [cap or amount]})
    assert r.ok, (r.code, r.message)
    return r.data["mandates"][0]["mandateId"]


def collect(sb, payee_addr, mandate_id):
    """The payee collects its due cycle itself (anvil dev accounts are unlocked)."""
    sb.cast("send", "--rpc-url", sb.rpc_url, "--unlocked", "--from", payee_addr,
            sb.address("savings"), "collect(uint256)", str(mandate_id))


def settle_pass(sb, until=None, timeout=20):
    """The daemon's background pass (reconcile, scan, settle_retiring) runs once at start-up;
    restart it and poll `until(client)` (a status check) until true."""
    import time
    sb.restart_daemon()
    end = time.time() + timeout
    while True:
        time.sleep(1)
        if until is None or until(sb.client()) or time.time() > end:
            return


def status(c, *sections):
    r = c.submit({"intent": "status", "sections": list(sections)})
    assert r.ok, (r.code, r.message)
    return r.data


def notes(r):
    return [n for card in r.cards() for n in card.get("notes", [])]
