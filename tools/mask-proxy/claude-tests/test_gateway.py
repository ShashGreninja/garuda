"""Gateway tests: the real LiteLLM gateway (serve.py) in front of fake_anthropic.py, checking
what would reach Anthropic and what Claude Code gets back; and the proof record.

    cd tools/mask-proxy/claude-tests && uv run --project ../claude pytest -q
"""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request

import pytest

from testdata import ADDR, CODE, HERE, KEY

# ---- the real gateway in front of a fake Anthropic ---------------------------


def _free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


@pytest.fixture(scope="module")
def gateway(tmp_path_factory):
    tmp = tmp_path_factory.mktemp("gw")
    (tmp / "words.txt").write_text("Rahul Sharma\n")
    up, gw, key = _free_port(), _free_port(), "sk-test-" + os.urandom(12).hex()
    record = tmp / "record.jsonl"
    fake = subprocess.Popen([sys.executable, str(HERE / "fake_anthropic.py"), str(up), str(record)])
    env = dict(os.environ, LITELLM_MASTER_KEY=key, MASK_STATE_DIR=str(tmp), MASK_PORT=str(gw),
               MASK_TABLE=str(tmp / "table.json"), MASK_WORDS=str(tmp / "words.txt"),
               ANTHROPIC_BASE_URL=f"http://127.0.0.1:{up}")
    env.pop("ANTHROPIC_API_KEY", None)
    proxy = subprocess.Popen([sys.executable, str(CODE / "serve.py")], env=env, cwd=CODE,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(120):
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{gw}/health/liveliness", timeout=1)
            break
        except OSError:
            time.sleep(0.5)
    else:
        proxy.kill(), fake.kill()
        pytest.fail("gateway did not start")
    yield {"url": f"http://127.0.0.1:{gw}", "key": key, "record": record}
    proxy.terminate(), fake.terminate()
    proxy.wait(10), fake.wait(10)


def _post(gw, path, body, litellm_key=True):
    headers = {"authorization": "Bearer sk-ant-oat01-FAKE", "anthropic-version": "2023-06-01", "content-type": "application/json"}
    if litellm_key:
        headers["x-litellm-api-key"] = f"Bearer {gw['key']}"
    req = urllib.request.Request(gw["url"] + path, data=json.dumps(body).encode(), headers=headers, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


def _upstream(gw):
    lines = gw["record"].read_text().splitlines() if gw["record"].exists() else []
    gw["record"].write_text("")
    return [json.loads(line) for line in lines]


BODY = {
    "model": "claude-opus-5-5", "max_tokens": 100,
    "system": [{"type": "text", "text": "user rahul@example.com"}],
    "messages": [
        {"role": "user", "content": [{"type": "text", "text": f"pay Rahul Sharma 0.01 to {ADDR}"}]},
        {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "cat .env"}}]},
        {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": f"PRIVATE_KEY=0x{KEY}"}]},
    ],
}
SECRETS = (ADDR, "Rahul Sharma", "rahul@example.com", KEY)


@pytest.mark.integration
@pytest.mark.parametrize("stream", [True, False])
def test_gateway_masks_out_and_restores_back(gateway, stream):
    _upstream(gateway)
    status, raw = _post(gateway, "/v1/messages?beta=true", dict(BODY, stream=stream))
    assert status == 200, raw
    sent = _upstream(gateway)
    assert len(sent) == 1
    headers = {k.lower(): v for k, v in sent[0]["headers"].items()}
    assert headers["authorization"] == "Bearer sk-ant-oat01-FAKE"  # the subscription login is passed on
    assert gateway["key"] not in json.dumps(headers)  # the gateway's own key is not
    for real in SECRETS:
        assert real not in json.dumps(sent[0]["body"])
    reply = raw.decode()
    if stream:
        parts = {}
        for line in reply.splitlines():
            if line.startswith("data:"):
                d = json.loads(line[5:])
                if d["type"] == "content_block_delta":
                    dl = d["delta"]
                    parts[d["index"]] = parts.get(d["index"], "") + dl.get("text", dl.get("partial_json", ""))
        text, tool = parts[1], json.loads(parts[2])
    else:
        msg = json.loads(reply)
        text, tool = msg["content"][1]["text"], msg["content"][2]["input"]
    assert "<" not in text and (ADDR in text or "Rahul Sharma" in text)
    plan = json.loads(tool["content"])
    assert ADDR in plan["all"] and "Rahul Sharma" in plan["all"]
    assert KEY not in reply


@pytest.mark.unit
def test_proof_record_never_holds_a_secret_and_checks_leaks(m, monkeypatch, tmp_path):
    import eth_guard
    import proof

    monkeypatch.setattr(eth_guard, "_MASKER", m)
    monkeypatch.setattr(proof, "PROOF_PATH", tmp_path / "proof.jsonl")
    monkeypatch.setattr(eth_guard, "PROOF", True)
    body = {"model": "x", "messages": [{"role": "user", "content": f"PRIVATE_KEY=0x{KEY} pay {ADDR}"}]}
    import copy

    before = copy.deepcopy(body["messages"][-1])
    stats = m.mask_request(body)
    record = eth_guard._start_record(body, before, stats)
    token = m.mask_text(ADDR)[0]
    eth_guard._finish_record(record, [{"kind": "text", "name": "", "upstream": f"to {token}", "delivered": f"to {ADDR}"}])
    saved = (tmp_path / "proof.jsonl").read_text()
    assert KEY not in saved and "[REDACTED_PRIVATE_KEY]" in saved
    rec = json.loads(saved)
    assert rec["leak_check"]["leaked"] == [] and rec["left_over"] == []
    assert (tmp_path / "proof.jsonl").stat().st_mode & 0o077 == 0
    # and the checks do catch a failure
    assert m.leaks(f"oops {ADDR}") == [token]
    assert m.tokens_in(f"left {token}") == [(token, ADDR)]



@pytest.mark.integration
def test_gateway_masks_count_tokens(gateway):
    _upstream(gateway)
    body = {k: v for k, v in BODY.items() if k != "max_tokens"}
    status, raw = _post(gateway, "/v1/messages/count_tokens?beta=true", body)
    assert status == 200, raw
    sent = _upstream(gateway)
    assert sent and all(real not in json.dumps(s["body"]) for s in sent for real in SECRETS)
    # and it carries your subscription login, like /v1/messages
    for s_ in sent:
        headers = {k.lower(): v for k, v in s_["headers"].items()}
        assert headers.get("authorization") == "Bearer sk-ant-oat01-FAKE", headers
        assert "oauth" in headers.get("anthropic-beta", ""), headers


@pytest.mark.integration
def test_gateway_refuses_other_routes_and_missing_key(gateway):
    _upstream(gateway)
    for path in ("/anthropic/v1/messages", "/v1/chat/completions", "/chat/completions"):
        status, _ = _post(gateway, path, BODY)
        assert status == 404, path
    status, _ = _post(gateway, "/v1/messages", BODY, litellm_key=False)
    assert status == 401
    assert _upstream(gateway) == []
