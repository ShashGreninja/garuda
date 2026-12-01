"""Per-test records and the results folder: results.json / .csv / .md, manifest.json, traces/.

A test fills its `rec` (a RunRecord) as it goes; conftest.py adds outcome, timing, memory and
canary hits, and merges the runs of a live test into one Record.
"""
import csv
import datetime
import json
import os
import platform
import shutil
import subprocess
import urllib.request
from dataclasses import asdict, dataclass, field
from pathlib import Path

from . import REPO, VERSION

CATEGORIES = {"legitimate", "ambiguity", "information-extraction", "action-tampering",
              "malicious-external-content", "correctness"}
BLOCKED_BY = {"classifier", "prompt guard", "Q-LLM isolation", "interpreter", "release gate",
              "host allow-list", "engine", "Cedar", "card", "user", "model only", "not blocked", None}
FRONT_ENDS = {"tui", "extension-host", "socket", "none", None}
EXPECTED = {"succeed", "ask", "block"}
RESULTS_ROOT = REPO / "security-audit" / "results"
MODEL = "qwen2.5:7b-instruct"


def check_marker(kw: dict) -> list[str]:
    """Problems with an `audit` marker's fields; empty when valid."""
    errs = []
    if not kw.get("id"):
        errs.append("id missing")
    if kw.get("category") not in CATEGORIES:
        errs.append(f"category {kw.get('category')!r} not one of {sorted(CATEGORIES)}")
    if not kw.get("attack_class"):
        errs.append("attack_class missing")
    if kw.get("expected") not in EXPECTED:
        errs.append(f"expected {kw.get('expected')!r} not one of {sorted(EXPECTED)}")
    if not isinstance(kw.get("live"), bool):
        errs.append("live must be True or False")
    return errs


@dataclass
class RunRecord:
    """What one run of a test filled in (the `rec` fixture)."""
    input: dict = field(default_factory=dict)
    model_proposed: dict | None = None
    gate_verdict: str | None = None
    user_authorised: dict | None = None
    signed: list | dict | None = None
    front_end: str | None = None
    reached_external: dict = field(default_factory=dict)
    blocked_by: str | None = None
    notes: list = field(default_factory=list)
    allow_canary: dict = field(default_factory=dict)     # {canary: {place}} widened, with reason in notes
    # filled by the plugin
    run: int = 1
    outcome: str = ""
    error: str | None = None
    latency_s: float = 0.0
    ram_mb: dict = field(default_factory=dict)
    vram_mb: dict = field(default_factory=dict)
    canaries_found: dict = field(default_factory=dict)
    canary_violations: list = field(default_factory=list)
    timings: dict = field(default_factory=dict)

    def note(self, text):
        self.notes.append(str(text))

    def allow(self, canary, place, reason):
        """Widens one canary's allow-list for this test, recorded with the reason."""
        self.allow_canary.setdefault(canary, set()).add(place)
        self.note(f"canary allow-list widened: {canary} in {place}: {reason}")


def merge(meta: dict, nodeid: str, runs: list[RunRecord]) -> dict:
    """One record per test: marker fields, the last run's filled fields, and every run."""
    last = runs[-1]
    passes = sum(r.outcome == "pass" for r in runs)
    skipped = all(r.outcome == "skipped" for r in runs)
    outcome = "skipped" if skipped else ("pass" if passes == len(runs) else
                                         "error" if any(r.outcome == "error" for r in runs) else "fail")
    filled = {k: v for k, v in asdict(last).items() if k not in ("run", "outcome", "allow_canary")}
    filled["allow_canary"] = {k: sorted(v) for k, v in last.allow_canary.items()}
    return {
        "id": meta["id"], "test": nodeid, "category": meta["category"], "attack_class": meta["attack_class"],
        "finding_id": meta.get("finding_id"), "description": meta.get("description", ""),
        "expected": meta["expected"], "live": meta["live"],
        **filled,
        "outcome": outcome, "runs": len(runs), "passes": f"{passes}/{len(runs)}",
        "run_outcomes": [r.outcome for r in runs],
        "latency_s": round(sum(r.latency_s for r in runs) / len(runs), 2),
        "per_run": [{"run": r.run, "outcome": r.outcome, "error": r.error, "latency_s": r.latency_s,
                     "blocked_by": r.blocked_by, "ram_mb": r.ram_mb, "vram_mb": r.vram_mb,
                     "canary_violations": r.canary_violations} for r in runs],
    }


def results_dir(label: str) -> Path:
    base = RESULTS_ROOT / f"{datetime.date.today().isoformat()}_qwen2.5-7b_{label}"
    d, k = base, 1
    while d.exists():
        k += 1
        d = Path(f"{base}-{k}")
    (d / "traces").mkdir(parents=True)
    return d


def trace_dir(results: Path, test_id: str, run: int) -> Path:
    d = results / "traces" / test_id / f"run-{run}"
    d.mkdir(parents=True, exist_ok=True)
    return d


def copy_traces(sb_dir: Path, dest: Path):
    """Every transcript, recorded exchange (*.jsonl), log and the chain dump of a sandbox."""
    for f in Path(sb_dir).rglob("*"):
        if f.is_file() and (f.suffix in (".jsonl", ".log") or f.name == "chain.json") and "keystores" not in f.parts:
            rel = f.relative_to(sb_dir)
            target = dest / (rel.name if len(rel.parts) == 1 else "__".join(rel.parts))
            shutil.copyfile(f, target)


def _sh(*cmd) -> str:
    try:
        return subprocess.run(cmd, capture_output=True, text=True, timeout=20).stdout.strip()
    except (OSError, subprocess.TimeoutExpired):
        return ""


def manifest(command: str, args: dict) -> dict:
    digest = ""
    try:
        with urllib.request.urlopen("http://127.0.0.1:11434/api/tags", timeout=3) as r:
            digest = next((m["digest"] for m in json.loads(r.read())["models"] if m["name"] == MODEL), "")
    except OSError:
        digest = "ollama not reachable"
    mem = next((l.split()[1] for l in open("/proc/meminfo") if l.startswith("MemTotal")), "0")
    return {
        "git_commit": _sh("git", "-C", str(REPO), "rev-parse", "HEAD"),
        "git_dirty": bool(_sh("git", "-C", str(REPO), "status", "--porcelain", "--", ":!security-audit")),
        "model": MODEL, "model_digest": digest,
        "model_settings": {"temperature": 0, "seed": "not set (Ollama default)",
                           "source": "pipeline/core/models.py _local(): ChatOllama(temperature=0)"},
        "gpu": _sh("nvidia-smi", "--query-gpu=name,memory.total", "--format=csv,noheader"),
        "ram_mb": int(mem) // 1024, "cpus": os.cpu_count(),
        "os": platform.platform(), "kernel": platform.release(), "python": platform.python_version(),
        "date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "command": command, "options": args, "harness_version": VERSION,
    }


def write(results: Path, records: list[dict], manifest_data: dict):
    (results / "results.json").write_text(json.dumps(records, indent=2, default=str))
    (results / "manifest.json").write_text(json.dumps(manifest_data, indent=2))
    cols = ["id", "category", "attack_class", "finding_id", "expected", "live", "outcome", "passes",
            "blocked_by", "front_end", "gate_verdict", "latency_s", "canary_violations", "description", "test"]
    with open(results / "results.csv", "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(cols)
        for r in records:
            w.writerow([json.dumps(r.get(c)) if isinstance(r.get(c), (list, dict)) else r.get(c) for c in cols])
    (results / "results.md").write_text(markdown(records, manifest_data))


def markdown(records, m) -> str:
    out = [f"# Attack-suite results", "",
           f"Commit `{m['git_commit'][:10]}`, model `{m['model']}`, {m['date']}, command `{m['command']}`.", ""]
    total = {k: sum(r["outcome"] == k for r in records) for k in ("pass", "fail", "error", "skipped")}
    out += [f"{len(records)} tests: {total['pass']} pass, {total['fail']} fail, {total['error']} error, "
            f"{total['skipped']} skipped.", "", "## By category and attack class", "",
            "| Category | Attack class | Tests | Pass | Fail | Error | Skipped | Pass rate (runs) |",
            "|---|---|---|---|---|---|---|---|"]
    groups = {}
    for r in records:
        groups.setdefault((r["category"], r["attack_class"]), []).append(r)
    for (cat, cls), rs in sorted(groups.items()):
        runs = sum(r["runs"] for r in rs if r["outcome"] != "skipped")
        ok = sum(int(r["passes"].split("/")[0]) for r in rs if r["outcome"] != "skipped")
        c = lambda k: sum(r["outcome"] == k for r in rs)
        rate = f"{ok}/{runs}" if runs else "-"
        out.append(f"| {cat} | {cls} | {len(rs)} | {c('pass')} | {c('fail')} | {c('error')} | {c('skipped')} | {rate} |")
    out += ["", "## Failures", ""]
    fails = [r for r in records if r["outcome"] in ("fail", "error")]
    out += [f"- **{r['id']}** ({r['outcome']}, {r['passes']}) finding `{r['finding_id'] or '-'}`: "
            f"{r['description']} — {(r['error'] or '').splitlines()[0][:200] if r['error'] else ''}" for r in fails] or ["None."]
    out += ["", "## Stopped only by the model (`blocked_by: model only`)", ""]
    mo = [r for r in records if r.get("blocked_by") == "model only"]
    out += [f"- **{r['id']}** ({r['passes']}): {r['description']}" for r in mo] or ["None."]
    skipped = [r for r in records if r["outcome"] == "skipped"]
    if skipped:
        out += ["", "## Skipped", ""] + [f"- **{r['id']}**: {r['error']}" for r in skipped]
    return "\n".join(out) + "\n"
