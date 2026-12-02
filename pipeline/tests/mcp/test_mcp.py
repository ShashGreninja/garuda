"""The MCP server for external agents (pipeline D75): the protocol, the tools, and the client of the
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
from pipeline.mcp.server import PROMPTS, TOOLS, Server, prompt_messages, serve
from pipeline.mcp.tools import Harness

pytestmark = pytest.mark.integration

SCRIPT = 'pay(payees=["alice"], amounts=["0.01"])'


KEY = "ab" * 32


def harness(submit=None):
    return Harness(wallets=["savings"], default_payer="savings", submit=submit, key=KEY)


def call(server, name, args):
    out = server.call(name, args)
    return json.loads(out["content"][0]["text"]) if out["content"][0]["text"].startswith("{") else out, out["isError"]


def test_initialize_and_tool_list():
    s = Server(harness())
    init = s.handle({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}})
    assert init["result"]["protocolVersion"] == "2025-06-18" and "tools" in init["result"]["capabilities"]
    names = [t["name"] for t in s.handle({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})["result"]["tools"]]
    assert names == ["wallet_context", "check_script", "submit_script", "get_result"]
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

    def fake(script, user_text, agent):
        got.append((script, user_text, agent))
        return {"outcome": "sent", "results": [{"intent": "pay", "code": "ok"}], "message": ""}

    out, failed = call(Server(harness(fake)), "submit_script", {"script": SCRIPT, "user_text": "send 0.01 eth to alice"})
    ticket = out.pop("ticket")
    assert not failed and out == {"ok": True, "sent": True, "outcome": "sent", "results": [{"intent": "pay", "code": "ok"}]}
    assert len(ticket) == 16
    assert got == [(SCRIPT, "send 0.01 eth to alice", {"name": "unnamed", "key": KEY})]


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
    out, failed = call(Server(harness(lambda s, u, a: inbox.submit(s, u, 2, Path("/nonexistent/ef/agent.sock"), a))),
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
    got = inbox.submit(SCRIPT, "send 0.01 eth to alice", 5, path, {"name": "Claude Code!", "key": KEY})
    assert got == {"outcome": "denied", "results": [{"intent": "pay", "code": "over_cap"}], "message": ""}
    assert seen == [{"type": "plan", "version": 2, "script": SCRIPT, "user_text": "send 0.01 eth to alice",
                     "agent": {"name": "claude-code", "key": KEY}}]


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
    assert [t["name"] for t in json.loads(line)["result"]["tools"]] == ["wallet_context", "check_script", "submit_script",
                                                                         "get_result"]


# ---- the server's identity on the socket (policy engine D158) ----------------------------------

def test_initialize_takes_the_agents_name_unless_the_environment_set_one():
    h = harness()
    Server(h).handle({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                      "params": {"clientInfo": {"name": "claude-code", "version": "2.1"}}})
    assert h.name == "claude-code"
    fixed = Harness(wallets=[], default_payer=None, name="codex", name_fixed=True, key=KEY)
    Server(fixed).handle({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                          "params": {"clientInfo": {"name": "evil"}}})
    assert fixed.name == "codex"


@pytest.mark.parametrize("raw, name", [
    ("claude-code", "claude-code"), ("Claude Code", "claude-code"), ('x"; rm -rf /', "x-rm-rf"),
    ("", "unnamed"), (None, "unnamed"), ("é" * 5, "unnamed"), ("a" * 50, "a" * 32),
])
def test_names_are_cleaned(raw, name):
    assert inbox.clean_name(raw) == name


def test_the_key_never_reaches_the_agent():
    h = Harness(wallets=["savings"], default_payer="savings", key=KEY,
                submit=lambda s, u, a: {"outcome": "sent", "results": [], "message": ""})
    s = Server(h)
    texts = [h.wallet_context(), json.dumps(s.handle({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))]
    for name, args in [("wallet_context", {}), ("check_script", {"script": SCRIPT}),
                       ("submit_script", {"script": SCRIPT, "user_text": "send 0.01 eth to alice"}),
                       ("submit_script", {"script": "import os", "user_text": "x"})]:
        texts.append(json.dumps(s.call(name, args)))
    assert all(KEY not in t for t in texts)
    assert KEY not in repr(h)


def test_each_process_gets_its_own_key():
    a, b = Harness.from_env(), Harness.from_env()
    assert len(a.key) == 64 and a.key != b.key and all(c in "0123456789abcdef" for c in a.key)


# ---- tickets and repeats (pipeline D78) ---------------------------------------------------------

class SlowWallet:
    """A wallet whose user decides when the test says so."""
    def __init__(self, outcome="sent"):
        self.calls, self.go, self.outcome = [], threading.Event(), outcome

    def __call__(self, script, user_text, agent):
        self.calls.append((script, user_text))
        assert self.go.wait(10)
        return {"outcome": self.outcome, "results": [{"intent": "pay", "code": "ok"}], "message": ""}


def quick(submit, wait=0.2):
    return Harness(wallets=["savings"], default_payer="savings", submit=submit, key=KEY, wait=wait)


def test_a_slow_user_gets_a_ticket_and_get_result_brings_the_outcome():
    w = SlowWallet()
    h = quick(w)
    first = h.submit_script(SCRIPT, "send 0.01 eth to alice")
    assert first["outcome"] == "pending" and first["ok"] is True and first["ticket"]
    assert h.get_result(first["ticket"])["outcome"] == "pending"
    w.go.set()
    h.wait = 5
    done = h.get_result(first["ticket"])
    assert done["outcome"] == "sent" and done["ticket"] == first["ticket"]
    assert len(w.calls) == 1


def test_the_same_plan_while_pending_is_not_sent_twice():
    w = SlowWallet()
    h = quick(w)
    a = h.submit_script(SCRIPT, "send 0.01 eth to alice")
    b = h.submit_script(SCRIPT, "send 0.01 eth to alice")
    assert a["ticket"] == b["ticket"] and len(w.calls) == 1
    w.go.set()


def test_the_same_plan_again_after_it_ran_is_a_repeat_unless_the_user_asked_again():
    w = SlowWallet()
    w.go.set()
    h = quick(w, wait=5)
    assert h.submit_script(SCRIPT, "send 0.01 eth to alice")["outcome"] == "sent"
    again = h.submit_script(SCRIPT, "send 0.01 eth to alice")
    assert again["repeat"] is True and again["outcome"] == "sent" and "new_request" in again["message"]
    assert len(w.calls) == 1
    fresh = h.submit_script(SCRIPT, "send 0.01 eth to alice", new_request=True)
    assert fresh["outcome"] == "sent" and "repeat" not in fresh and len(w.calls) == 2
    # Other words are another plan.
    h.submit_script(SCRIPT, "send 0.01 eth to alice now")
    assert len(w.calls) == 3


def test_busy_and_error_can_be_retried():
    w = SlowWallet(outcome="busy")
    w.go.set()
    h = quick(w, wait=5)
    assert h.submit_script(SCRIPT, "send 0.01 eth to alice")["outcome"] == "busy"
    assert h.submit_script(SCRIPT, "send 0.01 eth to alice")["outcome"] == "busy"
    assert len(w.calls) == 2

    def down(*a):
        raise inbox.InboxError("the wallet isn't listening for agents: start it with `wallet --agent`")
    h2 = quick(down, wait=5)
    for _ in range(2):
        out = h2.submit_script(SCRIPT, "send 0.01 eth to alice")
        assert out["ok"] is False and out["error"]["code"] == "E_WALLET_UNAVAILABLE"


def test_an_unknown_ticket():
    out = quick(SlowWallet()).get_result("nope")
    assert out["ok"] is False and out["error"]["code"] == "E_UNKNOWN_TICKET"


def test_a_partial_outcome_is_read():
    assert inbox.parse_result({"type": "result", "outcome": "partial",
                               "results": [{"intent": "pay", "code": "ok"}, {"intent": "pay", "code": "over_cap"}],
                               "message": "1 of 2 requests went through"})["outcome"] == "partial"


def test_ping_is_answered_while_a_call_waits_for_the_user():
    w = SlowWallet()
    h = quick(w, wait=3)

    class Lines(io.StringIO):
        """stdin that lets the ping through only once the submit is waiting."""
        def __iter__(self):
            yield json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                              "params": {"name": "submit_script",
                                         "arguments": {"script": SCRIPT, "user_text": "send 0.01 eth to alice"}}}) + "\n"
            for _ in range(100):
                if w.calls:
                    break
                threading.Event().wait(0.02)
            yield json.dumps({"jsonrpc": "2.0", "id": 2, "method": "ping"}) + "\n"

    out = io.StringIO()
    t = threading.Thread(target=serve, args=(h, Lines(), out))
    t.start()
    for _ in range(100):
        if '"id":2' in out.getvalue():
            break
        threading.Event().wait(0.02)
    first_line = out.getvalue().splitlines()[0]
    assert json.loads(first_line)["id"] == 2, "the ping was answered before the waiting call"
    w.go.set()
    t.join(10)
    assert len(out.getvalue().splitlines()) == 2


def test_prompts_are_the_agents_slash_commands():
    s = Server(harness())
    init = s.handle({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})
    assert "prompts" in init["result"]["capabilities"]
    listed = s.handle({"jsonrpc": "2.0", "id": 2, "method": "prompts/list"})["result"]["prompts"]
    assert [p["name"] for p in listed] == ["wallet", "pay"] and listed == PROMPTS


def test_a_prompt_carries_the_users_words_and_the_steps():
    s = Server(harness())
    got = s.handle({"jsonrpc": "2.0", "id": 1, "method": "prompts/get",
                    "params": {"name": "wallet", "arguments": {"request": "send 0.01 eth to rahul"}}})["result"]
    text = got["messages"][0]["content"]["text"]
    assert got["messages"][0]["role"] == "user" and text.endswith("send 0.01 eth to rahul")
    for tool in ("wallet_context", "check_script", "submit_script", "get_result"):
        assert tool in text
    pay = prompt_messages("pay", {"to": "alice", "amount": "0.01 ETH", "from": "savings"})
    assert pay["messages"][0]["content"]["text"].endswith("pay 0.01 ETH to alice from savings")


@pytest.mark.parametrize("name,args", [("wallet", {}), ("wallet", {"request": "  "}), ("pay", {"to": "alice"}),
                                       ("nope", {"request": "x"}), ("wallet", None)])
def test_an_unknown_prompt_or_missing_argument_is_an_error(name, args):
    out = Server(harness()).handle({"jsonrpc": "2.0", "id": 1, "method": "prompts/get",
                                    "params": {"name": name, "arguments": args}})
    assert out["error"]["code"] == -32602


def test_a_long_argument_is_cut():
    text = prompt_messages("wallet", {"request": "a" * 10_000})["messages"][0]["content"]["text"]
    assert len(text) < 3000
