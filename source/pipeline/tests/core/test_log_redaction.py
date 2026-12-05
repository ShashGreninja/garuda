"""Nothing secret reaches a log: flowtrace's plain(), the redacting logger, tracebacks and stderr (pipeline D124)."""
import io
import logging

import pytest

from pipeline.core.security import logging as safe_logging
from pipeline.core.security.secrets import scrub_urls
from pipeline.devtools.flowtrace.plain import REDACTED, plain

pytestmark = [pytest.mark.unit, pytest.mark.regression("pipeline D124", "DR-LOG-1")]

KEY = "sk-or-v1-" + "0123456789abcdef" * 4
ALCHEMY = "https://eth-sepolia.g.alchemy.com/v2/AbCdEfGh12345678IjKl"
HEX = "ab" * 32


def test_flowtrace_masks_a_bare_key_and_cuts_urls_to_their_host():
    out = plain({"config": {"remote": {"openrouter": {"base_url": "https://openrouter.ai/api/v1", "key": KEY}}},
                 "agent": {"name": "claude-code", "key": "9f8e7d6c"}, "url": ALCHEMY, "keys": ["a"], "token": "<ADDR_1>"})
    assert out["config"]["remote"]["openrouter"]["key"] == REDACTED and out["agent"]["key"] == REDACTED
    assert out["config"]["remote"]["openrouter"]["base_url"] == "https://openrouter.ai/…"
    assert out["url"] == "https://eth-sepolia.g.alchemy.com/…"
    assert out["agent"]["name"] == "claude-code" and out["keys"] == ["a"] and out["token"] == "<ADDR_1>"
    assert "AbCdEf" not in str(out) and KEY not in str(out)


def test_flowtrace_redacts_key_shaped_values_under_any_name():
    out = plain({"message": f"my key is {HEX}", "note": f"use {KEY}"})
    assert HEX not in str(out) and KEY not in str(out)


@pytest.mark.parametrize("text,want", [
    (f"rpc add {ALCHEMY} please", "rpc add https://eth-sepolia.g.alchemy.com/… please"),
    ("https://user:pw@node.example:8545/rpc?apikey=zz", "https://node.example:8545/…"),
    ("https://rpc.sepolia.org/", "https://rpc.sepolia.org/"),
    ("see https://example.com", "see https://example.com"),
])
def test_scrub_urls(text, want):
    assert scrub_urls(text) == want


def _logger(stream):
    log = logging.getLogger(f"pipeline.test.{id(stream)}")
    log.propagate = False
    handler = logging.StreamHandler(stream)
    handler.addFilter(safe_logging.RedactingFilter())
    handler.setFormatter(logging.Formatter("%(levelname)s %(message)s"))
    log.addHandler(handler)
    return log


def test_a_logged_traceback_is_redacted_too():
    out = io.StringIO()
    try:
        raise ValueError(f"bad rpc {ALCHEMY} with {KEY}")
    except ValueError:
        _logger(out).exception("the call failed for %s", ALCHEMY)
    text = out.getvalue()
    assert "Traceback" in text and "ValueError" in text
    for leak in ("AbCdEfGh12345678IjKl", KEY):
        assert leak not in text, text


def test_stderr_writes_are_redacted_and_trace_lines_pass():
    inner = io.StringIO()
    s = safe_logging.RedactingStream(inner)
    s.write(f"Traceback (most recent call last):\n  ValueError: {ALCHEMY}\nOT {{\"name\": \"x\"}}\n")
    s.write("FT {\"url\": \"kept as flowtrace wrote it\"}\npartial ")
    s.write(f"line with {HEX}")
    s.flush()
    text = inner.getvalue()
    assert "AbCdEf" not in text and HEX not in text
    assert 'OT {"name": "x"}\n' in text and 'FT {"url": "kept as flowtrace wrote it"}\n' in text
    assert "partial line with" in text


def test_setup_guards_stderr_once(monkeypatch):
    fake = io.StringIO()
    monkeypatch.setattr("sys.stderr", fake)
    safe_logging.guard_stderr()
    safe_logging.guard_stderr()
    import sys
    assert isinstance(sys.stderr, safe_logging.RedactingStream) and sys.stderr.inner is fake
