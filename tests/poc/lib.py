"""Shared helpers for the pentest PoCs. Run with: uv run --with pexpect python -I tests/poc/<poc>.py

Everything runs against a throwaway anvil on 127.0.0.1:8545 (the engine's fixed anvil URL)
and a temporary store/db/spool. Only anvil's unlocked dev accounts are used (`--unlocked`),
so no private key is ever passed to cast.
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ENGINE = ROOT / "policy-engine/engine/target/debug/policy-engine"
FOUNDRY = Path.home() / ".foundry/bin"
os.environ["PATH"] = f"{FOUNDRY}:{os.environ['PATH']}"
RPC = "http://127.0.0.1:8545"
# anvil's first two public dev accounts (unlocked by default; keys are never used here)
DEV0 = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
DEV1 = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"
ALICE = "0x00000000000000000000000000000000000a11ce"
PASSWORD = "correct-horse-1"


def sh(*args, check=True, **kw):
    r = subprocess.run(list(args), capture_output=True, text=True, **kw)
    if check and r.returncode != 0:
        raise RuntimeError(f"{args}: {r.stdout}{r.stderr}")
    return r


def cast(*args, check=True):
    return sh("cast", args[0], "--rpc-url", RPC, *args[1:], check=check).stdout.strip()


class Anvil:
    def __init__(self, *extra):
        self.p = subprocess.Popen(
            ["anvil", "--port", "8545", "--silent", *extra],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        for _ in range(200):
            if sh("cast", "chain-id", "--rpc-url", RPC, check=False).returncode == 0:
                return
            time.sleep(0.1)
        raise RuntimeError("anvil did not start")

    def __enter__(self):
        return self

    def __exit__(self, *a):
        self.p.kill()
        self.p.wait()


class Env:
    """A temporary store/db/spool, removed on exit."""

    def __init__(self):
        self.root = Path(tempfile.mkdtemp(prefix="pe-poc-"))
        self.store = self.root / "cfg/store.json"
        self.db = self.root / "state/pe.db"
        self.spool = self.root / "spool"
        for d in ["inbox", "processing", "done", "rejected"]:
            (self.spool / d).mkdir(parents=True)

    def __enter__(self):
        return self

    def __exit__(self, *a):
        shutil.rmtree(self.root, ignore_errors=True)

    def args(self, *a):
        return [
            "--store", str(self.store), "--db", str(self.db), "--spool", str(self.spool), *a
        ]

    def run(self, *a, check=False):
        return sh(str(ENGINE), *self.args(*a), check=check)

    def spawn(self, *a, timeout=60):
        import pexpect

        child = pexpect.spawn(
            str(ENGINE), self.args(*a), encoding="utf-8", timeout=timeout,
            env={**os.environ, "HOME": str(self.root), "NO_COLOR": "1"},
        )
        child.logfile_read = sys.stdout
        return child

    def data(self):
        return json.loads(self.store.read_text())

    def write(self, data):
        self.store.parent.mkdir(parents=True, exist_ok=True)
        self.store.write_text(json.dumps(data, indent=2))


def set_password(env, pw=PASSWORD):
    c = env.spawn("password", "set")
    c.expect("New policy password")
    c.sendline(pw)
    c.expect("Repeat it")
    c.sendline(pw)
    c.expect("saved")
    c.wait()


DOWN = "\x1b[B"


def result(name, ok, detail=""):
    print(f"\n=== {name}: {'REPRODUCED' if ok else 'not reproduced'} {detail}")
    return ok
