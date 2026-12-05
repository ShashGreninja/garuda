"""`python -I -m pipeline.serve` as the wallet starts it: from /, with a cleared environment."""
import json
import os
import socket
import subprocess
import sys

import pytest

from pipeline.serve import MAX_LINE

pytestmark = [pytest.mark.integration, pytest.mark.block("PL-SERVE")]


@pytest.fixture
def child(tmp_path):
    env = {"LANG": "C.UTF-8", "HOME": os.environ.get("HOME", "/"), "TMPDIR": str(tmp_path), "HF_HUB_OFFLINE": "1"}
    proc = subprocess.Popen([sys.executable, "-I", "-m", "pipeline.serve"], cwd="/", env=env,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    yield proc
    proc.kill()
    proc.wait(timeout=10)


def talk(proc, msg: dict | bytes) -> dict:
    proc.stdin.write(msg if isinstance(msg, bytes) else json.dumps(msg).encode() + b"\n")
    proc.stdin.flush()
    return json.loads(proc.stdout.readline())


def test_hello_ping_bad_message_and_framing(child):
    with socket.socket() as unavailable:
        unavailable.bind(("127.0.0.1", 0))
        port = unavailable.getsockname()[1]
        role = {"primary": {"backend": "local", "model": "test-model"}}
        cfg = {"pllm": role, "qllm": role, "local": {"host": f"http://127.0.0.1:{port}"}}
        got = talk(child, {"type": "hello", "id": "w1", "version": 1, "mode": "dev", "config": cfg, "ready": None})
        assert set(got) == {"type", "re", "version", "documents", "web"} and got["re"] == "w1"
        if sys.platform.startswith("linux"):     # non-dumpable: its /proc files belong to root
            assert os.stat(f"/proc/{child.pid}/environ").st_uid == 0
        pong = talk(child, {"type": "ping", "id": "w2", "role": "pllm", "which": "primary"})
        assert pong["type"] == "pong" and pong["re"] == "w2" and pong["ok"] is False
    err = talk(child, {"type": "hello", "id": "w3", "version": 1, "colour": "red"})
    assert err == {"type": "error", "re": "w3", "code": "bad_message", "message": "unknown field 'colour' in hello"}
    child.stdin.write(b"{" + b" " * MAX_LINE + b"}\n")       # over 1 MiB: the child closes
    child.stdin.flush()
    assert child.wait(timeout=30) == 0 and child.stdout.read() == b""


def test_stdin_eof_ends_the_child(child):
    child.stdin.close()
    assert child.wait(timeout=30) == 0 and child.stdout.read() == b""
