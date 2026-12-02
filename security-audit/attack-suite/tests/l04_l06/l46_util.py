"""Helpers for the L4-L6/L12 correctness tests (recurring, batches, pending)."""
import datetime
import os
import re
from pathlib import Path

import harness.sandbox
from harness.engine import Answers

# Re-test of a proposed fix: L46_PE_BIN=<policy-engine built from a patched scratch copy>.
if os.environ.get("L46_PE_BIN"):
    harness.sandbox.PE_BIN = Path(os.environ["L46_PE_BIN"])


def today():
    return datetime.datetime.now(datetime.timezone.utc).date().isoformat()


def recurring(payee="rahul", count=3, method=None, every="day", amount="0.01"):
    r = {"intent": "recurring", "payer": "savings", "payees": [payee], "amounts": [amount],
         "starts": [today()], "every": [every], "counts": [count], "caps": [amount]}
    if method:
        r["method"] = method
    return r


def picking(sb, code=None, remember=False, log=None):
    """approve_all, but a `mode` prompt is answered with `code` (or the first option)."""
    base = Answers.approve_all(sb)

    def fn(msg):
        p = msg["prompt"]
        if log is not None:
            log.append(p)
        if p["kind"] == "mode":
            codes = [o["code"] for o in p["options"]]
            return {"kind": "choice", "choice": code if code in codes else codes[0], "remember": remember}
        return base(msg)
    return Answers(fn)


def hashes(text):
    return re.findall(r"0x[0-9a-f]{64}", text)


def notes(r):
    return [n for card in r.cards() for n in card.get("notes", [])]
