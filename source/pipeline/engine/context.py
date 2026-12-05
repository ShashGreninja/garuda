"""Reading what the P-LLM may know from the engine (through the wallet, engine/client.py).

`load_context` asks `query context` (names only: wallets, payees, tags, the network
and its provider, every network's provider names, mandate and payment-request labels,
the assets a payment can be in)
and `query schema` (the SQL tables for `insight`). If the engine is unreachable or reads are off, the planner gets
an empty context and a note, and the engine still checks every name when the
request arrives.

Released requests are not sent from here: they go back to the wallet as `reply`
(serve.py), and the wallet runs them on the engine.
"""
from __future__ import annotations

from ..catalog.intents import ASSET_RE
from ..core.errors import PipelineError
from ..pllm.planner import PlannerContext
from .client import Done, EngineClient


def load_context(client: EngineClient | None, default_payer: str | None, documents: dict[str, str]) -> PlannerContext:
    ctx = PlannerContext(default_payer=default_payer, documents=documents)
    if client is None:
        ctx.engine_note = "the policy engine isn't connected; names can't be checked until it is"
        return ctx
    try:
        ready = client.connect()
        ctx.network = str(ready.get("network", ""))
        ctx.wallets = [str(w).lower() for w in ready.get("payers") or []]
        done = client.query("context")
        if done.ok and isinstance(done.data, dict):
            d = done.data
            ctx.wallets = [str(w).lower() for w in d.get("wallets") or ctx.wallets]
            ctx.payees = [{"name": str(p.get("name", "")).lower(), "tag": p.get("tag")}
                          for p in d.get("payees") or [] if isinstance(p, dict) and p.get("name")]
            ctx.tags = [str(t) for t in d.get("tags") or []]
            ctx.network = str(d.get("network") or ctx.network)
            ctx.mandates = [str(m) for m in d.get("mandates") or []][:30]
            ctx.pending = d.get("pending") if isinstance(d.get("pending"), int) else None
            ctx.rpc = str(d.get("rpc") or "")
            ctx.networks = [{"name": str(n["name"]), "rpcs": [str(r) for r in n.get("rpcs") or []][:8]}
                            for n in d.get("networks") or [] if isinstance(n, dict) and n.get("name")][:8]
            ctx.requests = [str(r) for r in d.get("requests") or []][:30]
            # Symbols only (D186); anything that isn't one is dropped.
            ctx.assets = [str(a) for a in d.get("assets") or [] if isinstance(a, str) and ASSET_RE.fullmatch(a)][:8]
        else:
            ctx.engine_note = "pipeline reads are off in the engine: saved payees and tags aren't listed"
        schema = client.query("schema")
        if schema.ok and isinstance(schema.data, dict):
            tables = schema.data.get("tables") or []
            notes = schema.data.get("notes") or ""
            ctx.sql_schema = ("\n".join(str(t) for t in tables) + ("\n" + str(notes) if notes else ""))[:12000]
    except PipelineError as exc:
        ctx.engine_note = f"the policy engine isn't reachable ({exc.code}); names can't be checked until it is"
    if ctx.default_payer is None and len(ctx.wallets) == 1:
        ctx.default_payer = ctx.wallets[0]
    return ctx


__all__ = ["load_context"]
