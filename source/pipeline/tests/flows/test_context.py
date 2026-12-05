"""`load_context`: what the P-LLM learns from `query context` (names only)."""
from datetime import datetime, timezone

import pytest

from pipeline.engine.client import Done
from pipeline.engine.context import load_context

pytestmark = [pytest.mark.unit, pytest.mark.block("PL-SERVE")]   # pipeline/engine/context.py

CONTEXT = {
    "wallets": ["savings"], "payees": [{"name": "alice", "tag": "rent"}], "tags": ["rent"],
    "network": "sepolia", "rpc": "ours",
    "networks": [{"name": "sepolia", "rpcs": ["publicnode", "ours"]}, {"name": "anvil", "rpcs": ["local"]}],
    "mandates": [], "pending": 0, "requests": ["alice #3: 0.5 ETH into savings"],
}


class Engine:
    def connect(self):
        return {"network": "sepolia", "payers": ["savings"]}

    def query(self, what):
        return Done(True, "ok", "", CONTEXT if what == "context" else {"tables": []})


def test_context_lists_networks_providers_and_request_labels():
    ctx = load_context(Engine(), None, {})
    assert ctx.rpc == "ours" and ctx.requests == ["alice #3: 0.5 ETH into savings"]
    assert ctx.networks[1] == {"name": "anvil", "rpcs": ["local"]} and ctx.default_payer == "savings"
    block = ctx.block(datetime(2026, 11, 16, tzinfo=timezone.utc))
    assert "network: sepolia (provider ours)" in block
    assert "networks and their providers: sepolia [publicnode, ours]; anvil [local]" in block
    assert "open payment requests (number after #): alice #3: 0.5 ETH into savings" in block
