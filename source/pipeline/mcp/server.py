"""A minimal MCP server over stdio: JSON-RPC 2.0, one message per line.

Only what a tools-only server needs: `initialize`, `ping`, `tools/list`, `tools/call`;
notifications are accepted and ignored. Written by hand instead of pulling in an SDK so
the code that faces an untrusted agent stays small enough to read in one sitting.

stdout carries protocol messages only; logs go to stderr.
"""
from __future__ import annotations

import json
import logging
import sys
import threading
from typing import IO, Any

from .tools import Harness, as_text

log = logging.getLogger("pipeline.mcp")

PROTOCOL_VERSIONS = ("2025-06-18", "2025-03-26", "2024-11-05")
SERVER_INFO = {"name": "ethereum-wallet-planner", "version": "0.1.0"}
MAX_LINE = 1_000_000
INSTRUCTIONS = ("Plans wallet actions on test networks for the user. Call wallet_context once per chat, write a "
                "script, then submit_script with the user's own words (it checks the script first): the "
                "user's running wallet checks it and the user approves every payment there.")

_SCRIPT = {"type": "string", "description": "The script, in the language wallet_context describes."}
TOOLS = [
    {"name": "wallet_context",
     "description": "The script language, rules, catalog of intents and the wallet names. Read it first.",
     "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
     "annotations": {"readOnlyHint": True, "openWorldHint": False}},
    {"name": "check_script",
     "description": "Check a script against the allowed language without running it.",
     "inputSchema": {"type": "object", "properties": {"script": _SCRIPT},
                     "required": ["script"], "additionalProperties": False},
     "annotations": {"readOnlyHint": True, "openWorldHint": False}},
    {"name": "submit_script",
     "description": ("Run the script in the user's wallet (started with `wallet --agent`). The wallet checks "
                     "it against user_text like a typed message, the user confirms anything not in their "
                     "words and approves each payment with their own password. Waits, then returns only "
                     "the outcome (sent, denied, cancelled, busy or error) and a code per request. "
                     "Test networks only."),
     "inputSchema": {"type": "object", "properties": {
         "script": _SCRIPT,
         "user_text": {"type": "string", "description": "The user's request, copied word for word."},
         "new_request": {"type": "boolean", "description": (
             "Only when the user asked again for a request that already ran: without it, the same "
             "script and words within ten minutes answer the first result and send nothing.")}},
         "required": ["script", "user_text"], "additionalProperties": False},
     "annotations": {"readOnlyHint": False, "destructiveHint": True, "idempotentHint": False,
                     "openWorldHint": False}},
    {"name": "get_result",
     "description": ("The outcome of a plan submit_script answered \"pending\" for (the user is still deciding "
                     "in the wallet). Waits a while; call it again if it still says pending."),
     "inputSchema": {"type": "object", "properties": {"ticket": {"type": "string"}},
                     "required": ["ticket"], "additionalProperties": False},
     "annotations": {"readOnlyHint": True, "openWorldHint": False}},
]


class Server:
    def __init__(self, harness: Harness):
        self.harness = harness

    def handle(self, msg: Any) -> dict | None:
        """One incoming message -> the response to write, or None for a notification."""
        if not isinstance(msg, dict) or msg.get("jsonrpc") != "2.0" or not isinstance(msg.get("method"), str):
            return _err(msg.get("id") if isinstance(msg, dict) else None, -32600, "invalid request")
        mid, method = msg.get("id"), msg["method"]
        if "id" not in msg:
            return None                         # notifications/initialized, cancelled, ...
        params = msg.get("params") if isinstance(msg.get("params"), dict) else {}
        if method == "initialize":
            info = params.get("clientInfo")
            self.harness.set_client_name(info.get("name") if isinstance(info, dict) else None)
            asked = params.get("protocolVersion")
            version = asked if asked in PROTOCOL_VERSIONS else PROTOCOL_VERSIONS[0]
            return _ok(mid, {"protocolVersion": version, "capabilities": {"tools": {"listChanged": False}},
                             "serverInfo": SERVER_INFO, "instructions": INSTRUCTIONS})
        if method == "ping":
            return _ok(mid, {})
        if method == "tools/list":
            return _ok(mid, {"tools": TOOLS})
        if method == "tools/call":
            return _ok(mid, self.call(params.get("name"), params.get("arguments")))
        return _err(mid, -32601, f"method not found: {method[:80]}")

    def call(self, name: object, args: object) -> dict:
        args = args if isinstance(args, dict) else {}
        try:
            if name == "wallet_context":
                out: object = self.harness.wallet_context()
            elif name == "check_script":
                out = self.harness.check_script(args.get("script"))
            elif name == "submit_script":
                out = self.harness.submit_script(args.get("script"), args.get("user_text"),
                                                 args.get("new_request", False))
            elif name == "get_result":
                out = self.harness.get_result(args.get("ticket"))
            else:
                return {"content": [{"type": "text", "text": f"unknown tool: {str(name)[:80]}"}], "isError": True}
        except Exception as exc:  # noqa: BLE001 - a bug must not leak data or kill the server
            log.exception("tool %s crashed", name)
            out = {"ok": False, "error": {"code": "E_INTERNAL", "message": type(exc).__name__, "line": 0}}
        failed = isinstance(out, dict) and out.get("ok") is False
        return {"content": [{"type": "text", "text": as_text(out)}], "isError": failed}


def serve(harness: Harness, stdin: IO[str] = sys.stdin, stdout: IO[str] = sys.stdout) -> None:
    """Reads requests one per line. A `tools/call` runs on its own thread, so a call waiting for
    the user doesn't hold up `ping` or other calls (D78); answers are written whole, one at a time."""
    server = Server(harness)
    lock = threading.Lock()
    calls: list[threading.Thread] = []

    def write(reply: dict | None) -> None:
        if reply is not None:
            with lock:
                stdout.write(json.dumps(reply, separators=(",", ":"), ensure_ascii=False) + "\n")
                stdout.flush()

    for line in stdin:
        if not line.strip():
            continue
        if len(line) > MAX_LINE:
            write(_err(None, -32600, "message too large"))
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            write(_err(None, -32700, "parse error"))
            continue
        if isinstance(msg, dict) and msg.get("method") == "tools/call" and "id" in msg:
            th = threading.Thread(target=lambda m=msg: write(server.handle(m)), daemon=True)
            th.start()
            calls.append(th)
            calls = [c for c in calls if c.is_alive()]
        else:
            write(server.handle(msg))
    for th in calls:
        th.join()


def _ok(mid: Any, result: dict) -> dict:
    return {"jsonrpc": "2.0", "id": mid, "result": result}


def _err(mid: Any, code: int, message: str) -> dict:
    return {"jsonrpc": "2.0", "id": mid, "error": {"code": code, "message": message}}


__all__ = ["TOOLS", "Server", "serve"]
