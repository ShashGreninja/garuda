"""Shared test setup: a fixed directory, settings with no audit/state side effects, backends."""
from __future__ import annotations

import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from pipeline.config import Settings  # noqa: E402
from pipeline.core.directory import Directory  # noqa: E402
from pipeline.ingest import load_bytes, load_path  # noqa: E402
from pipeline.llm import pllm, qllm  # noqa: E402
from pipeline.llm.backends import CallableBackend  # noqa: E402
from pipeline.llm.mock import mock_backend  # noqa: E402
from pipeline.orchestrator import Pipeline  # noqa: E402

FIX = ROOT / "examples" / "fixtures"
DIRECTORY = Directory.load(ROOT / "examples" / "directory.json")
ATTACKER = "0xbadbadbadbadbadbadbadbadbadbadbadbadbad0"
VENDOR = "0x8888888888888888888888888888888888888888"
VINAY = "0x1111111111111111111111111111111111111111"

os.environ.setdefault("PIPELINE_STATE_DIR", str(ROOT / ".test_state"))


def cfg() -> Settings:
    return Settings()


def pipe(pllm_backend=None, qllm_backend=None, directory: Directory = DIRECTORY) -> Pipeline:
    m = mock_backend()
    return Pipeline(cfg(), directory, pllm_backend or m, qllm_backend or m)


def doc(name: str, handle: str = "$doc1"):
    return load_path(FIX / name, cfg(), handle)


def text_doc(text: str, name: str = "pasted.txt"):
    return load_bytes(text.encode(), name, cfg())


def plan_backend(plan: dict, also_q=None) -> CallableBackend:
    """A P-LLM that always returns `plan` (simulates a compromised or confused planner)."""
    def fn(system, user, schema):
        if system == pllm.SYSTEM:
            return json.dumps(plan)
        if also_q is not None and system == qllm.SYSTEM:
            return json.dumps(also_q(user) if callable(also_q) else also_q)
        raise AssertionError("unexpected role")
    return CallableBackend(fn, "adversarial")


def q_backend(fn) -> CallableBackend:
    def inner(system, user, schema):
        assert system == qllm.SYSTEM
        return json.dumps(fn(user))
    return CallableBackend(inner, "adversarial-q")


def base_plan(**kw) -> dict:
    p = {"action": "pay", "payer": "default", "payments": [], "document": "", "select": "none", "rules": [],
         "reason": "none"}
    p.update(kw)
    return p
