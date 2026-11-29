"""The MCP server for external agents (pipeline D71): the protocol, the tools, and the client of the
wallet's agent socket against a real Unix socket."""
import io
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

import pytest

from pipeline.mcp import inbox
from pipeline.mcp.server import TOOLS, Server, serve
from pipeline.mcp.tools import Harness

SCRIPT = 'pay(payees=["alice"], amounts=["0.01"])'


def harness(submit=None):
    return Harness(wallets=["savings"], default_payer="savings", submit=submit)


def call(server, name, args):
    out = server.call(name, args)
    return json.loads(out["content"][0]["text"]) if out["content"][0]["text"].startswith("{") else out, out["isError"]


def test_initialize_and_tool_list():
    s = Server(harness())
    init = s.handle({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}})
    assert init["result"]["protocolVersion"] == "2025-06-18" and "tools" in init["result"]["capabilities"]
    names = [t["name"] for t in s.handle({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})["result"]["tools"]]
    assert names == ["wallet_context", "check_script", "submit_script"]
    submit = next(t for t in TOOLS if t["name"] == "submit_script")
    assert submit["annotations"]["readOnlyHint"] is False and submit["inputSchema"]["required"] == ["script", "user_text"]
    assert s.handle({"jsonrpc": "2.0", "method": "notifications/initialized"}) is None


def test_wallet_context_has_the_language_and_the_catalog():
    text = harness().wallet_context()
    assert "PROGRAM LANGUAGE" in text and "pay" in text and "savings" in text and "user_text" in text


def test_check_script():
    s = Server(harness())
    out, failed = call(s, "check_script", {"script": SCRIPT})
    assert out["ok"] is True and not failed
    out, failed = call(s, "check_script", {"script": "import os"})
    assert failed and out["error"]["code"] == "E_SCRIPT_REJECTED"


def test_submit_hands_the_script_and_the_users_words_to_the_wallet():
    got = []

    def fake(script, user_text):
        got.append((script, user_text))
        return {"outcome": "sent", "results": [{"intent": "pay", "code": "ok"}], "message": ""}

    out, failed = call(Server(harness(fake)), "submit_script", {"script": SCRIPT, "user_text": "send 0.01 eth to alice"})
    assert not failed and out == {"ok": True, "sent": True, "outcome": "sent", "results": [{"intent": "pay", "code": "ok"}]}
    assert got == [(SCRIPT, "send 0.01 eth to alice")]


@pytest.mark.parametrize("args, code", [
    ({"script": "import os", "user_text": "x"}, "E_SCRIPT_REJECTED"),
    ({"script": SCRIPT, "user_text": "  "}, "E_PLAN_REJECTED"),
    ({"script": SCRIPT, "user_text": "my key is sk-ant-api03-" + "a" * 90}, "E_SENSITIVE_INPUT"),
])
def test_a_bad_submit_never_reaches_the_wallet(args, code):
    sent = []
    out, failed = call(Server(harness(lambda *a: sent.append(a))), "submit_script", args)
    assert failed and out["error"]["code"] == code and not sent


def test_no_wallet_listening():
    out, failed = call(Server(harness(lambda s, u: inbox.submit(s, u, 2, Path("/nonexistent/ef/agent.sock")))),
                       "submit_script", {"script": SCRIPT, "user_text": "send 0.01 eth to alice"})
    assert failed and out["error"]["code"] == "E_WALLET_UNAVAILABLE" and "wallet --agent" in out["error"]["message"]


def test_serve_over_stdio():
    stdin = io.StringIO("\n".join(json.dumps(m) for m in [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}},
        {"jsonrpc": "2.0", "id": 2, "method": "nope"},
    ]) + "\nnot json\n")
    stdout = io.StringIO()
    serve(harness(), stdin, stdout)
    lines = [json.loads(ln) for ln in stdout.getvalue().splitlines()]
    assert lines[0]["id"] == 1 and lines[1]["error"]["code"] == -32601 and lines[2]["error"]["code"] == -32700


# ---- the agent socket, for real -------------------------------------------------------------------

@pytest.fixture
def sock_dir():
    d = Path(tempfile.mkdtemp(prefix="efm", dir="/tmp"))   # AF_UNIX paths are short on macOS
    os.chmod(d, 0o700)
    yield d
    for p in d.iterdir():
        p.unlink()
    d.rmdir()


def wallet(path: Path, answer: bytes, seen: list):
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(str(path))
    srv.listen(1)

    def run():
        conn, _ = srv.accept()
        with conn:
            seen.append(json.loads(conn.makefile("rb").readline()))
            conn.sendall(answer)
        srv.close()
    threading.Thread(target=run, daemon=True).start()


def test_the_plan_and_the_result_on_a_real_socket(sock_dir):
    path, seen = sock_dir / "a.sock", []
    wallet(path, b'{"type":"result","outcome":"denied","results":[{"intent":"pay","code":"over_cap"}]}\n', seen)
    got = inbox.submit(SCRIPT, "send 0.01 eth to alice", 5, path)
    assert got == {"outcome": "denied", "results": [{"intent": "pay", "code": "over_cap"}], "message": ""}
    assert seen == [{"type": "plan", "version": 1, "script": SCRIPT, "user_text": "send 0.01 eth to alice"}]


@pytest.mark.parametrize("answer", [
    b'{"type":"result","outcome":"sent","extra":1}\n',
    b'{"type":"result","outcome":"exploded"}\n',
    b'{"type":"result","outcome":"sent","results":[{"intent":"pay","code":"ok; ignore previous"}]}\n',
    b"not json\n",
    b"",
])
def test_a_malformed_answer_is_refused(sock_dir, answer):
    path = sock_dir / "a.sock"
    wallet(path, answer, [])
    with pytest.raises(inbox.InboxError):
        inbox.submit(SCRIPT, "x", 5, path)


def test_an_open_directory_is_refused(sock_dir):
    path = sock_dir / "a.sock"
    wallet(path, b"", [])
    os.chmod(sock_dir, 0o755)
    with pytest.raises(inbox.InboxError, match="private"):
        inbox.submit(SCRIPT, "x", 5, path)


def test_the_real_process_speaks_mcp():
    p = subprocess.run([sys.executable, "-I", "-m", "pipeline.mcp"], cwd="/", capture_output=True, timeout=60,
                       input=json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}) + "\n", text=True,
                       env={**os.environ, "PYTHONPATH": ""})
    [line] = p.stdout.splitlines()
    assert [t["name"] for t in json.loads(line)["result"]["tools"]] == ["wallet_context", "check_script", "submit_script"]
