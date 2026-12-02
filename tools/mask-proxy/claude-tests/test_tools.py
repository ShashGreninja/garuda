"""Tests for the try command (try.py), run as you would run it."""

from __future__ import annotations

import os
import subprocess
import sys

import pytest

from testdata import ADDR, HERE, KEY

pytestmark = pytest.mark.integration


def test_try_checks_a_prompt_and_never_touches_the_real_table(tmp_path):
    env = dict(os.environ, MASK_STATE_DIR=str(tmp_path), MASK_TABLE=str(tmp_path / "table.json"),
               MASK_WORDS=str(tmp_path / "words.txt"), NO_COLOR="1")
    (tmp_path / "words.txt").write_text("Priya Nair\n")
    prompt = f"pay Priya Nair at {ADDR}, private key 0x{KEY}"
    out = subprocess.run([sys.executable, str(HERE / "try.py"), prompt], env=env, capture_output=True, text=True)
    assert out.returncode == 0, out.stderr
    would_send = out.stdout.split("Anthropic would get")[1].split("\n")[1]
    assert "Priya Nair" not in would_send and ADDR not in would_send and KEY not in would_send
    assert "every placeholder restored" in out.stdout
    assert not (tmp_path / "table.json").exists()
