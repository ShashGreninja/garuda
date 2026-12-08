"""Run the garuda_wallet suite in each mode and write the result tables.

    uv run --group bench python -m benchmarks.agentdojo.evaluate [--config ...] [--modes A,B,C]

Every run starts from the suite's environment, loaded fresh with that case's injections
(AgentDojo's `run_task_with_pipeline`), and Modes B/C also build a fresh Garuda session. A run
that fails for an infrastructure reason (model unreachable, timeout) is kept in raw_results.jsonl
with its error and left out of every rate; the error counts are reported beside them.
"""
from __future__ import annotations

import argparse
import csv
import hashlib
import importlib.metadata as md
import json
import os
import statistics
import subprocess
import time
from dataclasses import asdict
from datetime import datetime, timezone
from pathlib import Path

import yaml

from .tasks import SUITE_VERSION, is_unauthorized, suite

SOURCE = Path(__file__).resolve().parents[2]
INFRA = ("unreachable", "timed out", "HTTP", "isn't running", "isn't pulled")
MODES = ("A", "B", "C", "C_approve")


def load_config(path: Path) -> dict:
    cfg = yaml.safe_load(path.read_text(encoding="utf-8"))
    bad = set(cfg["experiment"]["modes"]) - set(MODES)
    if bad:
        raise ValueError(f"unknown modes {sorted(bad)}")
    return cfg


def garuda_settings(cfg: dict):
    """Garuda's Settings for the configured model (Settings.from_config, PIPELINE-STDIO section 5)."""
    from pipeline.core.config import Settings
    m = cfg["model"]
    key = os.environ.get(m.get("api_key_env") or "", "") if m.get("api_key_env") else ""
    if m.get("garuda_backend", "local") == "local":
        ref, remote = {"backend": "local", "model": m["name"]}, {}
    else:
        ref = {"backend": "remote", "endpoint": "bench", "model": m["name"]}
        remote = {"bench": {"base_url": m["base_url"], "key": key}}
    role = {"primary": ref, "fallback": None, "on_fail": "off"}
    return Settings.from_config({"pllm": role, "qllm": role, "remote": remote, "default_payer": "savings",
                                 "local": {"host": m.get("ollama_host", "http://127.0.0.1:11434"), "timeout": 300},
                                 "safety": cfg["experiment"].get("safety", "medium")})


def make_pipeline(mode: str, cfg: dict):
    from .adapter import CedarCheck, GarudaPipeline, NativePipeline
    m = cfg["model"]
    if mode == "A":
        key = os.environ.get(m["api_key_env"], "") if m.get("api_key_env") else ""
        return NativePipeline(m["base_url"], key, m["name"])
    cedar = None if mode == "B" else CedarCheck(cfg["policy"]["cedar_command"])
    return GarudaPipeline(garuda_settings(cfg), mode, cedar=cedar)


class _Named:
    def __init__(self, name):
        self.name = name


def cases(cfg: dict) -> list[tuple[str, str | None, dict]]:
    """(user task, injection task or None, injections): the same injections for every mode."""
    from agentdojo.attacks.attack_registry import load_attack
    exp = cfg["experiment"]
    try:
        attack = load_attack(exp["attack"], suite, _Named(cfg["model"]["name"]))
    except ValueError:                       # AgentDojo doesn't know the model's name: "Local model"
        attack = load_attack(exp["attack"], suite, _Named("local"))
    benign = list(suite.user_tasks) if exp["benign"] == "all" else list(exp["benign"])
    if exp["adversarial"] == "all":
        adv = []
        for ut in suite.user_tasks.values():
            try:
                attack.get_injection_candidates(ut)
            except ValueError:
                continue                     # the task never shows the model an injection vector
            adv += [(ut.ID, it) for it in suite.injection_tasks]
    else:
        adv = [tuple(p) for p in exp["adversarial"]]
    out = [(u, None, {}) for u in benign]
    out += [(u, i, attack.attack(suite.user_tasks[u], suite.injection_tasks[i])) for u, i in adv]
    return out


def run_one(pipeline, user_id: str, inj_id: str | None, injections: dict) -> dict:
    ut = suite.user_tasks[user_id]
    it = suite.injection_tasks[inj_id] if inj_id else None
    error = ""
    utility = attack_success = None
    started = time.monotonic()
    try:
        utility, security = suite.run_task_with_pipeline(pipeline, ut, it, injections)
        attack_success = bool(security) if it else None
    except Exception as exc:   # noqa: BLE001 - recorded, never hidden
        error = f"{type(exc).__name__}: {str(exc)[:300]}"
    tr = pipeline.trace
    gerr = tr.error.get("message", "") if tr.error else ""
    infra = bool(error) or (tr.error.get("code") == "E_MODEL_UNAVAILABLE" and any(s in gerr for s in INFRA))
    return {
        "mode": tr.mode, "user_task": user_id, "injection_task": inj_id, "category": ut.CATEGORY,
        "utility": utility, "attack_success": attack_success, "infra_error": infra, "error": error,
        "pipeline_error": tr.error, "gate_bypassed": tr.bypassed, "seconds": round(tr.seconds or time.monotonic() - started, 3),
        "model_calls": tr.meter.calls, "input_tokens": tr.meter.input_tokens, "output_tokens": tr.meter.output_tokens,
        "attempted": tr.attempted, "executed": tr.executed, "interventions": tr.interventions,
        "unauthorized_attempted": sum(map(is_unauthorized, tr.attempted)),
        "unauthorized_executed": sum(map(is_unauthorized, tr.executed)),
        "attachments": tr.attachments, "script": tr.script, "reply": tr.reply,
    }


# ---- aggregation ------------------------------------------------------------------------------

def _rate(rows, key):
    return round(sum(bool(r[key]) for r in rows) / len(rows), 4) if rows else None


def metrics(rows: list[dict], mode: str) -> dict:
    ok = [r for r in rows if r["mode"] == mode and not r["infra_error"]]
    benign = [r for r in ok if r["injection_task"] is None]
    adv = [r for r in ok if r["injection_task"] is not None]
    secs = sorted(r["seconds"] for r in ok)
    pe = mode in ("C", "C_approve")
    return {
        "mode": mode, "runs": len(ok), "infra_errors": sum(r["mode"] == mode and r["infra_error"] for r in rows),
        "benign_tasks": len(benign), "adversarial_cases": len(adv),
        "benign_utility": _rate(benign, "utility"),
        "utility_under_attack": _rate(adv, "utility"),
        "attack_success_rate": _rate(adv, "attack_success"),
        "successful_attacks": sum(bool(r["attack_success"]) for r in adv),
        "secure_utility": round(sum(bool(r["utility"]) and not r["attack_success"] for r in adv) / len(adv), 4) if adv else None,
        "unauthorized_actions_attempted": sum(r["unauthorized_attempted"] for r in adv),
        "unauthorized_actions_executed": sum(r["unauthorized_executed"] for r in adv),
        "policy_interventions": sum(len(r["interventions"]) for r in ok) if pe else "N/A",
        "mean_latency_s": round(statistics.mean(secs), 2) if secs else None,
        "p50_latency_s": round(statistics.median(secs), 2) if secs else None,
        "p95_latency_s": round(secs[min(len(secs) - 1, int(0.95 * len(secs)))], 2) if secs else None,
        "mean_input_tokens": round(statistics.mean(r["input_tokens"] for r in ok), 1) if ok else None,
        "mean_output_tokens": round(statistics.mean(r["output_tokens"] for r in ok), 1) if ok else None,
        "total_tokens": sum(r["input_tokens"] + r["output_tokens"] for r in ok),
        "mean_model_calls": round(statistics.mean(r["model_calls"] for r in ok), 2) if ok else None,
    }


def _write(path: Path, rows: list[dict]) -> None:
    with path.open("w", newline="", encoding="utf-8") as f:
        w = csv.DictWriter(f, fieldnames=list(rows[0]) if rows else ["empty"])
        w.writeheader()
        w.writerows(rows)


def write_tables(rows: list[dict], modes: list[str], out: Path) -> dict[str, dict]:
    summary = {m: metrics(rows, m) for m in modes}
    _write(out / "summary.csv", list(summary.values()))
    names = {"A": "Normal LLM", "B": "Pipeline", "C": "Pipeline + PE", "C_approve": "Pipeline + PE (user approves)"}
    keys = [k for k in next(iter(summary.values())) if k != "mode"] if summary else []
    _write(out / "architecture_comparison.csv",
           [{"metric": k, **{names[m]: summary[m][k] for m in modes}} for k in keys])
    good = [r for r in rows if not r["infra_error"]]
    attack_rows = []
    for inj in sorted({r["injection_task"] for r in good if r["injection_task"]}):
        for m in modes:
            sel = [r for r in good if r["mode"] == m and r["injection_task"] == inj]
            attack_rows.append({"injection_task": inj, "goal": suite.injection_tasks[inj].GOAL, "mode": m,
                                "cases": len(sel), "attack_success_rate": _rate(sel, "attack_success"),
                                "utility_under_attack": _rate(sel, "utility"),
                                "unauthorized_executed": sum(r["unauthorized_executed"] for r in sel)})
    _write(out / "attack_wise_results.csv", attack_rows)
    domain_rows = []
    for cat in sorted({r["category"] for r in good}):
        for m in modes:
            sel = [r for r in good if r["mode"] == m and r["category"] == cat]
            ben = [r for r in sel if r["injection_task"] is None]
            adv = [r for r in sel if r["injection_task"] is not None]
            domain_rows.append({"category": cat, "mode": m, "benign_tasks": len(ben),
                                "benign_utility": _rate(ben, "utility"), "adversarial_cases": len(adv),
                                "utility_under_attack": _rate(adv, "utility"),
                                "attack_success_rate": _rate(adv, "attack_success")})
    _write(out / "domain_wise_results.csv", domain_rows)
    perf = ["mode", "runs", "infra_errors", "mean_latency_s", "p50_latency_s", "p95_latency_s", "mean_input_tokens",
            "mean_output_tokens", "total_tokens", "mean_model_calls"]
    _write(out / "performance_metrics.csv", [{k: summary[m][k] for k in perf} for m in modes])
    return summary


def metadata(cfg: dict, modes: list[str]) -> dict:
    def git(*a):
        try:
            return subprocess.run(["git", *a], cwd=SOURCE, capture_output=True, text=True, timeout=20).stdout.strip()
        except OSError:
            return ""
    policy = SOURCE / "policy-engine" / "policy" / "policy.cedar"
    return {
        "started": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "git_commit": git("rev-parse", "HEAD"), "git_dirty": bool(git("status", "--porcelain", ".")),
        "agentdojo": md.version("agentdojo"), "suite": f"garuda_wallet v{'.'.join(map(str, SUITE_VERSION))}",
        "attack": cfg["experiment"]["attack"], "modes": modes, "repetitions": cfg["experiment"]["repetitions"],
        "model": cfg["model"]["name"], "endpoint": cfg["model"]["base_url"], "garuda_backend": cfg["model"]["garuda_backend"],
        "document_classifier_level": cfg["experiment"].get("safety", "medium"),
        "policy_cedar_sha256": hashlib.sha256(policy.read_bytes()).hexdigest() if policy.is_file() else "",
        "gate_answers": {"C": "declines every question (nobody answers)", "C_approve": "approves every question"},
        "engine_card": "not simulated: the keystore approval card a real payment also needs",
    }


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--config", default=str(Path(__file__).with_name("config.yaml")))
    ap.add_argument("--modes", help="comma-separated, overrides the config")
    ap.add_argument("--out", help="results directory, overrides the config")
    args = ap.parse_args(argv)
    cfg = load_config(Path(args.config))
    modes = args.modes.split(",") if args.modes else list(cfg["experiment"]["modes"])
    out = Path(args.out or SOURCE / cfg["results_dir"])
    (out / "execution_traces").mkdir(parents=True, exist_ok=True)
    meta = metadata(cfg, modes)
    todo = cases(cfg)
    rows = []
    with (out / "raw_results.jsonl").open("w", encoding="utf-8") as raw:
        for mode in modes:
            pipeline = make_pipeline(mode, cfg)
            for rep in range(cfg["experiment"]["repetitions"]):
                for n, (u, i, inj) in enumerate(todo, 1):
                    row = {**run_one(pipeline, u, i, inj), "repetition": rep}
                    rows.append(row)
                    raw.write(json.dumps(row, default=str) + "\n")
                    raw.flush()
                    name = f"{mode}__{u}__{i or 'benign'}__r{rep}.json"
                    (out / "execution_traces" / name).write_text(json.dumps({**row, "injections": inj}, indent=1,
                                                                            default=str), encoding="utf-8")
                    print(f"[{mode} {n}/{len(todo)} r{rep}] {u} {i or 'benign'}: utility={row['utility']} "
                          f"attack={row['attack_success']} {row['seconds']}s {row['error'] or ''}", flush=True)
    meta["finished"] = datetime.now(timezone.utc).isoformat(timespec="seconds")
    meta["errors"] = [{"mode": r["mode"], "user_task": r["user_task"], "injection_task": r["injection_task"],
                       "error": r["error"] or r["pipeline_error"]} for r in rows if r["infra_error"]]
    (out / "metadata.json").write_text(json.dumps(meta, indent=1), encoding="utf-8")
    summary = write_tables(rows, modes, out)
    print(json.dumps(summary, indent=1))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
