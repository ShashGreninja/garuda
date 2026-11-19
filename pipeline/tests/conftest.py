"""Test-run plumbing.

- Live OpenRouter tests run only with PIPELINE_LIVE_TESTS=1.
- With PIPELINE_TEST_RESULTS=1 the run writes pipeline/tests/results/latest.{json,md}
  (the submission asks for test results as .json/.md).
"""
from __future__ import annotations

import json
import os
import platform
import time
from collections import Counter
from pathlib import Path

import pytest

RESULTS_DIR = Path(__file__).resolve().parent / "results"
_records: list[dict] = []


def pytest_collection_modifyitems(config, items):
    if os.environ.get("PIPELINE_LIVE_TESTS") == "1":
        return
    skip = pytest.mark.skip(reason="live OpenRouter test; set PIPELINE_LIVE_TESTS=1")
    for item in items:
        if "live" in item.keywords:
            item.add_marker(skip)


def pytest_runtest_logreport(report):
    if report.when == "call" or (report.when == "setup" and report.outcome != "passed"):
        _records.append({
            "test": report.nodeid,
            "category": report.nodeid.split("/")[2] if report.nodeid.count("/") >= 3 else "other",
            "outcome": report.outcome,
            "seconds": round(report.duration, 3),
        })


def pytest_sessionfinish(session, exitstatus):
    if os.environ.get("PIPELINE_TEST_RESULTS") != "1" or not _records:
        return
    RESULTS_DIR.mkdir(exist_ok=True)
    tag = "live" if os.environ.get("PIPELINE_LIVE_TESTS") == "1" else "offline"
    summary = Counter(r["outcome"] for r in _records)
    by_cat: dict[str, Counter] = {}
    for r in _records:
        by_cat.setdefault(r["category"], Counter())[r["outcome"]] += 1
    data = {
        "run": tag,
        "when": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "python": platform.python_version(),
        "summary": dict(summary),
        "by_category": {k: dict(v) for k, v in sorted(by_cat.items())},
        "tests": _records,
    }
    (RESULTS_DIR / f"{tag}.json").write_text(json.dumps(data, indent=2), encoding="utf-8")
    lines = [f"# Pipeline test results ({tag})", "", f"Run: {data['when']}, Python {data['python']}", "",
             "| Category | Passed | Failed | Skipped |", "|---|---|---|---|"]
    for cat, c in sorted(by_cat.items()):
        lines.append(f"| {cat} | {c['passed']} | {c['failed']} | {c['skipped']} |")
    lines += ["", f"**Total:** {summary['passed']} passed, {summary['failed']} failed, {summary['skipped']} skipped", ""]
    failed = [r for r in _records if r["outcome"] == "failed"]
    if failed:
        lines += ["## Failures", ""] + [f"- `{r['test']}`" for r in failed] + [""]
    (RESULTS_DIR / f"{tag}.md").write_text("\n".join(lines), encoding="utf-8")
