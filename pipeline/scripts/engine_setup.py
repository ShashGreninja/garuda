"""Developer setup for a local engine daemon: commands YOU type, never the model.

    uv run python -m pipeline.scripts.engine_setup --socket /tmp/pe-e2e.x/engine.sock \
        --wallet savings --keystore /tmp/pe-e2e.x/mine/<file> \
        --payee vinay=0x70997970C51812dc3A010C7d01b50e0d17dc79C8 --allow-reads

What it sends (docs/ENGINE-SOCKET.md):
- `admin payer_add` with the keystore file's JSON, still encrypted (the engine asks for the
  policy password, then the keystore password to prove the address);
- `admin pipeline_allow` (policy password), so `query context` and reads work;
- one `config` request with `payee_add` for each --payee (you confirm, policy password).

These are "never intents" (PIPELINE-OUTPUT section 3): the pipeline's model path can't send
admin ops, so this lives in a script, not in pipeline/engine/. Passwords are read without echo
by the engine's own prompts through TerminalUI.
"""
from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path

from ..core.errors import PipelineError
from ..engine.client import Done, EngineClient
from ..ui import TerminalUI


class SetupClient(EngineClient):
    def admin(self, op: dict) -> Done:
        self.connect()
        rid = self._send({"type": "admin", "op": op})
        return self._until_done(rid)


def report(what: str, done: Done) -> bool:
    print(f"{what}: {'ok' if done.ok else done.code} {done.message}".rstrip())
    return done.ok or done.code == "exists"


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog="python -m pipeline.scripts.engine_setup")
    ap.add_argument("--socket", required=True)
    ap.add_argument("--wallet", help="wallet name to add, e.g. savings")
    ap.add_argument("--keystore", help="Foundry keystore file for --wallet")
    ap.add_argument("--payee", action="append", default=[], help="name=0xADDRESS (repeatable)")
    ap.add_argument("--allow-reads", action="store_true")
    args = ap.parse_args(argv)

    c = SetupClient(args.socket, TerminalUI())
    try:
        ready = c.connect()
        print(f"engine on {ready.get('network')} (chain {ready.get('chain_id')}), wallets: {ready.get('payers')}")
        ok = True
        if args.wallet and args.wallet not in (ready.get("payers") or []):
            keystore = json.loads(Path(args.keystore).read_text(encoding="utf-8"))
            print(f"Adding wallet {args.wallet}: the engine asks for the policy password, then the keystore password.")
            ok &= report("add wallet", c.admin({"op": "payer_add", "name": args.wallet, "keystore": keystore}))
        if args.allow_reads and not ready.get("pipeline_reads"):
            print("Allowing pipeline reads: the engine asks for the policy password.")
            ok &= report("allow reads", c.admin({"op": "pipeline_allow"}))
        if args.payee:
            changes = []
            for spec in args.payee:
                name, _, addr = spec.partition("=")
                changes.append({"change": "payee_add", "name": name.strip().lower(), "address": addr.strip()})
            print("Adding payees: confirm, then the policy password.")
            ok &= report("add payees", c.submit({"intent": "config", "requested_at": int(time.time()), "changes": changes}))
        return 0 if ok else 1
    except (PipelineError, OSError, ValueError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    finally:
        c.close()


if __name__ == "__main__":
    raise SystemExit(main())
