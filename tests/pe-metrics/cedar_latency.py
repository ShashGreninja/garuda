#!/usr/bin/env python3
"""PE-3: how long a Cedar policy decision takes, next to the rest of a wallet turn.

    python3 tests/pe-metrics/cedar_latency.py tx-traces/traces/*.json
    python3 tests/pe-metrics/cedar_latency.py 'http://127.0.0.1:16686/api/traces?service=policy-engine&limit=1000'

Each argument is a Jaeger JSON export (Jaeger UI, or its /api/traces answer) or a URL that
returns one. Reads the `engine.cedar` spans the engine records around every decision
(engine/src/policy.rs, evaluate_with) and compares them with the spans around them.
Stdlib only.
"""
import json
import statistics
import sys
import urllib.request

COMPARE = [
    ("engine.cedar", "Cedar policy decision"),
    ("engine.rpc", "one RPC call to the node"),
    ("pipeline.model_call", "one model call (planner or extractor)"),
    ("pipeline.plan", "planning step"),
    ("wallet.turn", "whole wallet turn, including the user's prompts"),
]


def load(arg):
    if arg.startswith("http"):
        with urllib.request.urlopen(arg) as r:
            return json.load(r)
    with open(arg) as f:
        return json.load(f)


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, round(p / 100 * (len(xs) - 1)))]


def ms(us):
    return f"{us / 1000:,.1f} ms" if us < 10_000_000 else f"{us / 1_000_000:,.1f} s"


def main(args):
    spans, seen = {}, set()
    for arg in args:
        for trace in load(arg)["data"]:
            for s in trace["spans"]:
                if (s["traceID"], s["spanID"]) in seen:
                    continue
                seen.add((s["traceID"], s["spanID"]))
                spans.setdefault(s["operationName"], []).append(s["duration"])
    if not spans.get("engine.cedar"):
        sys.exit("no engine.cedar spans: was telemetry on (EF_OTEL=1)?")
    print("| Step | Spans | p50 | p95 | max |")
    print("|---|---:|---:|---:|---:|")
    for op, label in COMPARE:
        xs = spans.get(op)
        if xs:
            print(f"| {label} (`{op}`) | {len(xs)} | {ms(statistics.median(xs))} "
                  f"| {ms(pct(xs, 95))} | {ms(max(xs))} |")
    cedar = statistics.median(spans["engine.cedar"])
    for op in ("pipeline.model_call", "wallet.turn"):
        if spans.get(op):
            print(f"\nMedian {op} is {statistics.median(spans[op]) / cedar:,.0f}x a median Cedar decision.")


if __name__ == "__main__":
    main(sys.argv[1:] or sys.exit(__doc__))
