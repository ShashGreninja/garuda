import json
import os
import sys
from pathlib import Path

import pytest

from pipeline.core.errors import PipelineError
from pipeline.sinks.policy_engine import PolicyEngineSink, parse_payees, parse_payers, to_wsl_path
from pipeline.tests.helpers import ADDR2, SAVINGS, FakeRunner, settings_for_tests

FAKE_ENGINE = Path(__file__).resolve().parent.parent / "fixtures" / "fake_engine.py"
PAYLOAD = {"intent": "pay", "payer": "savings", "payees": ["alice"], "amounts": ["0.1"]}


def test_parse_engine_list_output_keeps_names_and_drops_payee_addresses():
    payers = f"{'savings':<16} {SAVINGS}  keystore: demo\n{'my wallet':<16} {ADDR2}  keystore: w2\n"
    payees = (f"{'name':<16} {'address':<42}  {'per-tx cap':>14}  {'weekly cap':>14}\n"
              f"{'alice':<16} {ADDR2}  {'1 ETH':>14}  {'-':>14}\n{'bob smith':<16} {SAVINGS}  {'-':>14}  {'-':>14}\n")
    assert parse_payers(payers) == {"savings": SAVINGS, "my wallet": ADDR2}
    assert parse_payees(payees) == ["alice", "bob smith"]


@pytest.mark.parametrize("win,wsl", [
    (r"C:\Users\me\AppData\Local\Temp\pipeline-x\request.json", "/mnt/c/Users/me/AppData/Local/Temp/pipeline-x/request.json"),
    ("/tmp/x/request.json", "/tmp/x/request.json"),
])
def test_wsl_path(win, wsl):
    assert to_wsl_path(win) == wsl


def test_run_writes_payload_and_removes_the_temp_file():
    r = FakeRunner()
    result = PolicyEngineSink(settings_for_tests(), runner=r).run(PAYLOAD, "anvil")
    assert result.sent
    [run] = r.runs
    assert run["payload"] == PAYLOAD and run["network"] == "anvil"
    assert run["cmd"][:2] == ["policy-engine", "run"]
    assert not os.path.exists(run["path"]) and not os.path.exists(os.path.dirname(run["path"]))


def test_wsl_command_gets_a_translated_path_and_store_flag():
    r = FakeRunner()
    s = settings_for_tests(engine_cmd=("wsl.exe", "-d", "Ubuntu", "--", "policy-engine"), engine_store="/home/u/s.json")
    PolicyEngineSink(s, runner=r).run(PAYLOAD, "sepolia")
    cmd = r.runs[0]["cmd"]
    assert cmd[:7] == ["wsl.exe", "-d", "Ubuntu", "--", "policy-engine", "--store", "/home/u/s.json"]
    if os.name == "nt":
        assert cmd[8].startswith("/mnt/")


def test_invalid_payload_never_reaches_the_engine():
    r = FakeRunner()
    with pytest.raises(PipelineError) as e:
        PolicyEngineSink(settings_for_tests(), runner=r).run({**PAYLOAD, "amounts": ["0"]}, "anvil")
    assert e.value.code == "E_PAYLOAD_INVALID" and not r.runs


@pytest.mark.parametrize("payload", [
    {**PAYLOAD, "payees": ["alice", "bob"]},                      # more payees than amounts
    {"payer": "savings", "payee": "alice", "amount": "0.1"},      # retired shape: the engine rejects it
])
def test_payloads_the_engine_would_reject_never_reach_it(payload):
    r = FakeRunner()
    with pytest.raises(PipelineError) as e:
        PolicyEngineSink(settings_for_tests(), runner=r).run(payload, "anvil")
    assert e.value.code == "E_PAYLOAD_INVALID" and not r.runs


def test_network_outside_allowlist_is_refused():
    with pytest.raises(PipelineError):
        PolicyEngineSink(settings_for_tests(), runner=FakeRunner()).run(PAYLOAD, "mainnet")


def test_missing_engine_binary():
    s = settings_for_tests(engine_cmd=("definitely-not-a-real-binary-xyz",))
    with pytest.raises(PipelineError) as e:
        PolicyEngineSink(s).run(PAYLOAD, "anvil")
    assert e.value.code == "E_ENGINE_MISSING"
    assert PolicyEngineSink(s).directory().available is False
    assert PolicyEngineSink(s).payee_saved("alice") is None


def test_real_subprocess_with_the_fake_engine(tmp_path, monkeypatch):
    log = tmp_path / "engine.log"
    monkeypatch.setenv("FAKE_ENGINE_LOG", str(log))
    s = settings_for_tests(engine_cmd=(sys.executable, str(FAKE_ENGINE)))
    sink = PolicyEngineSink(s)
    d = sink.directory()
    assert d.available and d.wallets == {"savings": SAVINGS} and d.mask_payees == ["alice"]
    assert sink.payee_saved("Alice") is True and sink.payee_saved("carol") is False
    assert sink.run(PAYLOAD, "anvil").sent
    entry = json.loads(log.read_text().strip())
    assert entry["payload"] == PAYLOAD and entry["argv"][0] == "run"
    monkeypatch.setenv("FAKE_ENGINE_EXIT", "1")
    assert sink.run(PAYLOAD, "anvil").exit_code == 1
