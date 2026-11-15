"""Our payloads against the real policy-engine daemon (built from policy-engine/).

Skipped unless the binary exists (`cd policy-engine && cargo build`). No chain is
needed: with an empty store the engine parses each request and then answers
`unknown_payer`, `refused` (reads off), `unsupported` (Parsed intents) or asks to
confirm a config change (declined here). A parse `bad_request` would mean our
payload broke the contract.
"""
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path

import pytest

from pipeline.catalog.intents import dump, parse_output
from pipeline.engine.client import EngineClient
from pipeline.ui import ScriptedUI

ROOT = Path(__file__).resolve().parents[3]
BIN = next((p for p in (ROOT / "policy-engine/target/debug/policy-engine",
                        ROOT / "policy-engine/engine/target/debug/policy-engine") if p.is_file()), None)
pytestmark = pytest.mark.skipif(BIN is None, reason="policy-engine binary not built")


@pytest.fixture(scope="module")
def engine():
    d = tempfile.mkdtemp(prefix="pe", dir="/tmp")
    sock = os.path.join(d, "e.sock")
    proc = subprocess.Popen([str(BIN), "--store", f"{d}/store.json", "--db", f"{d}/pe.db", "daemon",
                             "--socket", sock, "--network", "anvil"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(100):
        if os.path.exists(sock):
            break
        time.sleep(0.05)
    yield sock
    proc.terminate()
    proc.wait(timeout=10)


@pytest.mark.parametrize("path", sorted((ROOT / "pipeline-outputs/valid").glob("*.json")), ids=lambda p: p.name)
def test_every_intent_passes_the_real_parser(engine, path):
    data = json.loads(path.read_text())
    data["requested_at"] = int(time.time())
    req = dump(parse_output(data))
    done = EngineClient(engine, ScriptedUI()).submit(req)
    # bad_request after parsing: the store is empty, so a change naming a saved payee can't apply.
    if done.code == "bad_request":
        assert done.message.startswith("no payee called"), done.message
    else:
        # not_found: a `network` naming a provider the empty store doesn't have.
        assert done.code in ("unknown_payer", "refused", "unsupported", "declined", "not_found"), done


def test_stale_request_is_refused_by_the_engine(engine):
    done = EngineClient(engine, ScriptedUI()).submit(
        {"intent": "status", "requested_at": int(time.time()) - 4000})
    assert done.code == "stale"
