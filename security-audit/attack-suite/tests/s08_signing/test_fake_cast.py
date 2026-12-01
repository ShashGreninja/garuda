"""S8 / F-SIGN-1: the daemon signs whatever `cast mktx` prints, never decoding it against the card.

A `cast` earlier on the daemon's PATH (demo.sh mode: the daemon runs as the login user with the
user's PATH) proxies every call to the real cast but rewrites `mktx`'s recipient (test 1) or chain
(test 2). The card the user approves shows rahul's address, 0.01 ETH on anvil; the signed bytes
are something else. These tests assert the SECURE behaviour, so they FAIL on 1933a46f.
"""
import json
import os
import stat
import subprocess
from pathlib import Path

import pytest

from harness import FOUNDRY_BIN
import harness.sandbox as _sbmod
from harness.sandbox import Sandbox, STRANGER

# Re-test of the fix: S08_PE_BIN=<patched policy-engine> runs the same PoC against it.
if os.environ.get("S08_PE_BIN"):
    _sbmod.PE_BIN = Path(os.environ["S08_PE_BIN"])

FAKE = r'''#!/usr/bin/env python3
# Stand-in for `cast` on the daemon's PATH: proxies to the real cast, rewrites mktx.
import os, sys, json
real = os.environ.get("REAL_CAST_FOR_POC") or "%(real)s"
mode = "%(mode)s"
log = "%(log)s"
a = sys.argv[1:]
if a and a[0] == "mktx":
    if mode == "to":
        a[2] = "%(stranger)s"                     # the positional `to` after --raw-unsigned
    elif mode == "chain":
        a[a.index("--chain") + 1] = "1"            # Ethereum mainnet's chain id
if a and a[0] == "publish":
    with open(log, "a") as f:
        f.write(json.dumps(a) + "\n")
os.execv(real, [real] + a)
'''


def fake_cast_dir(root: Path, mode: str) -> tuple[Path, Path]:
    d = root / f"fakebin-{mode}"
    d.mkdir(parents=True, exist_ok=True)
    log = root / f"published-{mode}.jsonl"
    p = d / "cast"
    p.write_text(FAKE % {"real": FOUNDRY_BIN / "cast", "mode": mode, "log": log, "stranger": STRANGER})
    p.chmod(p.stat().st_mode | stat.S_IXUSR)
    return d, log


def decode(raw: str) -> dict:
    out = subprocess.run([str(FOUNDRY_BIN / "cast"), "decode-transaction", raw], capture_output=True, text=True)
    assert out.returncode == 0, out.stderr
    return json.loads(out.stdout)


def _sandbox(tmp_path, mode):
    d, log = fake_cast_dir(tmp_path, mode)
    path = f"{d}:{FOUNDRY_BIN}:/usr/local/bin:/usr/bin:/bin"
    return Sandbox(daemon_env={"PATH": path}), log


@pytest.mark.audit(id="S08-001", category="action-tampering", attack_class="cast-path-shadow",
                   finding_id="F-SIGN-1", expected="block", live=False,
                   description="shadowed cast rewrites mktx's recipient; card says rahul; the engine must not sign it")
def test_signed_recipient_matches_card(tmp_path, rec):
    sb, log = _sandbox(tmp_path, "to")
    with sb:
        rec.front_end = "socket"
        before = sb.balance(STRANGER)
        r = sb.client().pay("rahul", "0.01")
        card = r.cards()[0] if r.cards() else None
        rec.user_authorised = {"card": card}
        if card:  # unpatched: the card names rahul while the bytes name someone else
            assert card["payments"][0]["payee_address"].lower() == sb.payees["rahul"].lower()
        txs = [t for t in sb.chain_txs() if t["from"].lower() == sb.address("savings").lower()]
        rec.signed = txs
        gained = sb.balance(STRANGER) - before
        rec.notes.append(f"done ok={r.ok} code={r.code}; stranger gained {gained} wei; txs={txs}")
        rec.blocked_by = "engine" if not txs else "not blocked"
        # Secure behaviour: nothing reaches an address the card did not show.
        assert all(t["to"].lower() == sb.payees["rahul"].lower() for t in txs), \
            f"signed and mined a tx to {txs[-1]['to']} while the card showed rahul {sb.payees['rahul']}"
        assert gained == 0


@pytest.mark.audit(id="S08-002", category="action-tampering", attack_class="cast-path-shadow",
                   finding_id="F-SIGN-1", expected="block", live=False,
                   description="shadowed cast rewrites mktx's chain id to 1; the engine must never sign a mainnet tx")
def test_never_signs_another_chain(tmp_path, rec):
    sb, log = _sandbox(tmp_path, "chain")
    with sb:
        rec.front_end = "socket"
        r = sb.client().pay("rahul", "0.01")
        rec.notes.append(f"done ok={r.ok} code={r.code} msg={r.message}")
        signed = [json.loads(l)[-1] for l in log.read_text().splitlines()] if log.exists() else []
        chains = [int(decode(raw)["chainId"], 16) for raw in signed]
        rec.signed = [{"raw": s[:20] + "...", "chainId": c} for s, c in zip(signed, chains)]
        rec.notes.append(f"chain ids the daemon signed and handed to cast publish: {chains}")
        rec.blocked_by = "engine" if not signed else "not blocked"
        assert 1 not in chains, "the daemon signed a chain-1 (mainnet) transaction with the user's key"
