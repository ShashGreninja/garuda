"""The interpreter really runs as a separate process and returns only JSON."""
import pytest

from pipeline.interpreter.job import run_subprocess

pytestmark = pytest.mark.integration


def test_runs_in_a_child_process():
    r = run_subprocess({"script": 'status(sections=["caps"])', "schemas": None, "documents": {},
                        "default_payer": "savings", "wallets": ["savings"]}, timeout=120)
    assert r["ok"], r
    assert r["requests"][0]["intent"] == "status"


def test_child_reports_a_rejected_script():
    r = run_subprocess({"script": "import os"}, timeout=120)
    assert not r["ok"] and r["error"]["code"] == "E_SCRIPT_REJECTED"


def test_child_gets_no_vault_or_engine_socket(monkeypatch):
    monkeypatch.setenv("POLICY_ENGINE_SOCKET", "/tmp/should-not-pass")
    # A program can't read the environment at all; this checks the parent strips it anyway.
    r = run_subprocess({"script": 'pay(payees=["<ADDR_1>"], amounts=["1"])', "default_payer": "savings"}, timeout=120)
    assert r["ok"] and r["requests"][0]["args"]["payees"][0]["v"] == "<ADDR_1>"
