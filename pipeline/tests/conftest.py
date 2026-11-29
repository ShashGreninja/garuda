"""Test-run plumbing: live tests (real models) run only with PIPELINE_LIVE_TESTS=1."""
from __future__ import annotations

import os

import pytest


def pytest_collection_modifyitems(config, items):
    if os.environ.get("PIPELINE_LIVE_TESTS") == "1":
        return
    skip = pytest.mark.skip(reason="live model test; set PIPELINE_LIVE_TESTS=1")
    for item in items:
        if "live" in item.keywords:
            item.add_marker(skip)

