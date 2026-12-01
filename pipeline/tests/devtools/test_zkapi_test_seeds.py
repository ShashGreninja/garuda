"""The local zkAPI stack keeps ephemeral test signing seeds out of arguments."""

import importlib.util
from pathlib import Path
import sys

import pytest

pytestmark = [pytest.mark.unit, pytest.mark.block("FE-WALLET")]


def test_test_stack_uses_fresh_environment_values_without_putting_them_in_argv(monkeypatch):
    path = Path(__file__).resolve().parents[3] / "zkapi_test/stack/test_seeds.py"
    spec = importlib.util.spec_from_file_location("zkapi_test_seeds", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    values = iter(["a" * 62, "b" * 62])
    monkeypatch.setattr(module.secrets, "token_hex", lambda _: next(values))
    monkeypatch.setattr(sys, "argv", ["test_seeds.py", "/test/start.sh"])
    monkeypatch.setenv("ZKAPI_STATE_SEED", "old")
    captured = {}
    monkeypatch.setattr(module.os, "execve", lambda binary, args, env: captured.update(binary=binary, args=args, env=env))

    module.main()

    assert captured["binary"] == "/bin/bash"
    assert captured["args"] == ["bash", "/test/start.sh"]
    assert captured["env"]["ZKAPI_STATE_SEED"] == "0x" + "a" * 62
    assert captured["env"]["ZKAPI_CLEAR_SEED"] == "0x" + "b" * 62
    assert captured["env"]["ZKAPI_TEST_EPHEMERAL_SEEDS"] == "1"
