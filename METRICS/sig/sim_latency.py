#!/usr/bin/env python3
"""SIG-D: the time the two `eth_simulateV1` calls add to a payment, next to the rest of it.

    python3 METRICS/sig/sim_latency.py JAEGER_JSON_OR_URL...

Same inputs as METRICS/pe/cedar_latency.py (Jaeger exports or /api/traces URLs). The engine
records every node call as an `engine.rpc` span tagged `rpc.cmd` (engine/src/cast.rs,
`observed`); a payment simulates once before the card and once before signing (D223). Per
payment trace: the simulations, the engine's whole handling of the request (`engine.message`)
and that less the time waiting on the user's answers (`engine.prompt`). Stdlib only.
"""
import os
import statistics
import sys
from collections import defaultdict

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "pe"))
from cedar_latency import load, ms, pct  # noqa: E402

SIM = "rpc:eth_simulateV1"


def row(label, xs):
    return f"| {label} | {len(xs)} | {ms(statistics.median(xs))} | {ms(pct(xs, 95))} | {ms(max(xs))} |"


def main(args):
    traces, seen = defaultdict(list), set()
    for arg in args:
        for t in load(arg)["data"]:
            for s in t["spans"]:
                if (s["traceID"], s["spanID"]) not in seen:
                    seen.add((s["traceID"], s["spanID"]))
                    traces[s["traceID"]].append(s)
    calls, sims, rpcs, msgs, engine, share, models = [], [], [], [], [], [], []
    for spans in traces.values():
        tag = lambda s: {x["key"]: x["value"] for x in s["tags"]}.get("rpc.cmd")  # noqa: E731
        sim = [s["duration"] for s in spans if s["operationName"] == "engine.rpc" and tag(s) == SIM]
        rpcs += [s["duration"] for s in spans if s["operationName"] == "engine.rpc" and tag(s) != SIM]
        models += [s["duration"] for s in spans if s["operationName"] == "pipeline.model_call"]
        msg = [s["duration"] for s in spans if s["operationName"] == "engine.message"]
        if not sim or not msg:
            continue
        calls += sim
        sims.append(sum(sim))
        msgs.append(max(msg))
        own = max(msg) - sum(s["duration"] for s in spans if s["operationName"] == "engine.prompt")
        engine.append(own)
        share.append(sum(sim) / own)
    if not sims:
        sys.exit(f"no {SIM} spans: was telemetry on (OBS=1 / EF_OTEL=1)?")
    print("| Step | Count | p50 | p95 | max |")
    print("|---|---:|---:|---:|---:|")
    print(row("one `eth_simulateV1` call", calls))
    print(row("both simulations, per payment", sims))
    print(row("any other node call (`engine.rpc`)", rpcs))
    print(row("engine's handling of the payment, user's answers excluded", engine))
    print(row("engine's handling, user's answers included (`engine.message`)", msgs))
    if models:
        print(row("one model call (`pipeline.model_call`)", models))
    print(f"\nSimulation share of the engine's own time per payment: median {statistics.median(share):.1%}, "
          f"p95 {pct(share, 95):.1%} ({len(sims)} payments, {len(calls) / len(sims):.1f} calls each).")


if __name__ == "__main__":
    main(sys.argv[1:] or sys.exit(__doc__))
