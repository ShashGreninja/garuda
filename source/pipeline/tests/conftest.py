"""Test-run plumbing (reference/TESTING.md):
- live tests (real models) run only with PIPELINE_LIVE_TESTS=1;
- every test has exactly one tier (unit, integration, e2e): the file's `pytestmark`, or a
  per-test override, which wins; a `regression` names its bug;
- TEST_REQUIRE_TOOLS=1 (CI) turns every skip that isn't a live test into a failure, so a
  missing tesseract, Chromium, engine binary or classifier model can't hide."""
from __future__ import annotations

import os

import pytest

TIERS = ("unit", "integration", "e2e")
REQUIRE_TOOLS = os.environ.get("TEST_REQUIRE_TOOLS") == "1"


@pytest.hookimpl(tryfirst=True)       # before `-m` deselects, so it sees each item's one tier
def pytest_collection_modifyitems(config, items):
    bad = []
    tier_of = {}
    for item in items:
        for node in item.listchain():
            if sum(m.name in TIERS for m in node.own_markers) > 1:
                bad.append(f"{item.nodeid}: more than one tier on {node.name}")
        tier_of[item] = next((m.name for m in item.iter_markers() if m.name in TIERS), None)
        if tier_of[item] is None:
            bad.append(f"{item.nodeid}: no tier (mark it unit, integration or e2e)")
        for m in item.iter_markers("regression"):
            if not m.args or not all(isinstance(a, str) and a.strip() for a in m.args):
                bad.append(f"{item.nodeid}: regression needs the bug's id, e.g. regression(\"pipeline D25\")")
    if bad:
        raise pytest.UsageError("test tagging (reference/TESTING.md):\n  " + "\n  ".join(bad))
    # The closest tier wins: move file and class tiers down onto each test, so `-m unit` doesn't
    # also select a test that a per-test mark made integration.
    for item in items:
        for node in item.listchain()[:-1]:
            node.own_markers[:] = [m for m in node.own_markers if m.name not in TIERS]
        if not any(m.name in TIERS for m in item.own_markers):
            item.add_marker(tier_of[item])

    if os.environ.get("PIPELINE_LIVE_TESTS") == "1":
        return
    skip = pytest.mark.skip(reason="live model test; set PIPELINE_LIVE_TESTS=1")
    for item in items:
        if "live" in item.keywords:
            item.add_marker(skip)


def _required(report, reason):
    report.outcome = "failed"
    report.longrepr = f"skipped, but TEST_REQUIRE_TOOLS=1 needs every tool installed: {reason}"


@pytest.hookimpl(wrapper=True)
def pytest_runtest_makereport(item, call):
    report = yield
    if REQUIRE_TOOLS and report.skipped and not hasattr(report, "wasxfail") and not item.get_closest_marker("live"):
        _required(report, report.longrepr[-1] if isinstance(report.longrepr, tuple) else report.longrepr)
    return report


@pytest.hookimpl(wrapper=True)
def pytest_make_collect_report(collector):
    report = yield
    if REQUIRE_TOOLS and report.skipped:
        _required(report, report.longrepr[-1] if isinstance(report.longrepr, tuple) else report.longrepr)
    return report
