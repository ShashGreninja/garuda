"""Reading what the P-LLM may know from the engine, and handing released requests to it.

`load_context` asks `query context` (names only: wallets, payees, tags, the network
and its provider, every network's provider names, mandate and payment-request labels)
and `query schema` (the SQL tables for `insight`). If the engine is unreachable or reads are off, the planner gets
an empty context and a note, and the engine still checks every name when the
request arrives.

`deliver` sends a gate result: one `submit`, several independent `submit`s, or
one `sequence`; it shows each `done` to the user (data included) and returns a
short summary for the conversation memory with intents and codes only.
"""
from __future__ import annotations

import json

from ..core.errors import PipelineError
from ..gate.release import Released
from ..pllm.planner import PlannerContext
from ..ui import UI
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


def deliver(client: EngineClient, released: Released, ui: UI) -> str:
    reqs = released.requests
    att = released.attachments
    if released.mode == "sequence":
        done = client.sequence([(r, att.get(i, [])) for i, r in enumerate(reqs)])
        _show(ui, "sequence", done)
        steps = done.data.get("steps") if isinstance(done.data, dict) else None
        if isinstance(steps, list):
            return "; ".join(f"{r['intent']}: {s.get('code', '?')}" for r, s in zip(reqs, steps)) or done.code
        return f"sequence: {done.code}"
    summary = []
    for i, r in enumerate(reqs):
        done = client.submit(r, att.get(i, []))
        _show(ui, r["intent"], done)
        summary.append(f"{r['intent']}: {done.code}")
    return "; ".join(summary)


def _show(ui: UI, intent: str, done: Done) -> None:
    head = "done" if done.ok else f"not done ({done.code})"
    ui.say(f"policy engine [{intent}] {head}: {done.message}".rstrip(": "))
    if done.data not in (None, {}, []):
        if isinstance(done.data, dict) and {"columns", "rows"} <= set(done.data):
            ui.show("Result", _table(done.data))
        else:
            ui.show("Details", json.dumps(done.data, indent=2, ensure_ascii=False))


def _table(data: dict) -> str:
    cols = [str(c) for c in data.get("columns") or []]
    rows = [[("" if v is None else str(v)) for v in r] for r in data.get("rows") or []]
    # The engine sums in gwei (query schema notes); show ETH next to each *_gwei column, exactly.
    for i in reversed([i for i, c in enumerate(cols) if c.endswith("_gwei")]):
        cols.insert(i + 1, cols[i][:-5] + "_eth")
        for r in rows:
            r.insert(i + 1, _gwei_to_eth(r[i]) if i < len(r) else "")
    widths = [max([len(c)] + [len(r[i]) for r in rows if i < len(r)]) for i, c in enumerate(cols)]
    line = lambda vals: "  ".join(v.ljust(w) for v, w in zip(vals, widths))  # noqa: E731
    out = [line(cols), line(["-" * w for w in widths])] + [line(r) for r in rows]
    if data.get("truncated"):
        out.append("(truncated)")
    return "\n".join(out)


def _gwei_to_eth(text: str) -> str:
    from decimal import Decimal, InvalidOperation
    try:
        eth = Decimal(text) / Decimal(10**9)
    except InvalidOperation:
        return ""
    return format(eth.normalize(), "f")


__all__ = ["deliver", "load_context"]
