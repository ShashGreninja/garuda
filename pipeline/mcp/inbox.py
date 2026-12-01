"""The MCP server's side of the wallet's agent socket (docs/AGENT-INBOX.md, pipeline D75).

The wallet, started with `--agent`, listens on a Unix socket in a directory only its user can
open. `submit` connects, sends one `plan` (the agent's script and the user's own words), and
waits for the one `result`: what happened after the pipeline's check and the engine's approval
card. The wallet stays the only client of `engine.sock`; this process never sees an engine
prompt, a password, a balance or an address it didn't send.

Before connecting, the directory must be ours and closed to everyone else (0700, no group or
other bits) and the socket ours: then only this user (or root) can have put a listener there,
so a plan can't be handed to another user's process.

Every plan carries this server's identity (policy engine D158): the name the agent gave and a
random key made when the process started. The wallet asks the user once per wallet session
whether to allow a key it hasn't seen; the key never leaves this process otherwise and never
reaches the agent's model.
"""
from __future__ import annotations

import json
import os
import re
import secrets
import socket
import stat
import tempfile
from pathlib import Path

VERSION = 2
MAX_LINE = 1 << 20
OUTCOMES = ("sent", "partial", "denied", "cancelled", "busy", "error")
WORD = re.compile(r"[a-z0-9_]{1,40}")
MAX_MESSAGE = 300


NAME = re.compile(r"[a-z0-9._-]{1,32}")


def clean_name(raw: object) -> str:
    """The agent's own name for itself, cut to what the wallet shows: `[a-z0-9._-]{1,32}`."""
    if not isinstance(raw, str):
        return "unnamed"
    kept = "".join(c if c.isascii() and (c.isalnum() or c in "._-") else "-" for c in raw.strip().lower())
    name = re.sub(r"-{2,}", "-", kept).strip("-._")[:32].strip("-._")
    return name or "unnamed"


def new_key() -> str:
    """This process's key: 32 random bytes as hex, kept in memory only."""
    return secrets.token_hex(32)


class InboxError(Exception):
    """The socket couldn't be used; `message` is code-written and safe to show the agent."""

    def __init__(self, message: str):
        super().__init__(message)
        self.message = message


def socket_path() -> Path:
    """`PIPELINE_AGENT_SOCKET`, else `$XDG_RUNTIME_DIR/ef-wallet/agent.sock`, else
    `$HOME/.local/state/ef-wallet/agent.sock`, else `<tempdir>/ef-wallet-<uid>/agent.sock`.
    The wallet uses the same rule (policy engine D170: home before the shared temp directory)."""
    if env := os.environ.get("PIPELINE_AGENT_SOCKET"):
        return Path(env)
    if base := os.environ.get("XDG_RUNTIME_DIR"):
        return Path(base) / "ef-wallet" / "agent.sock"
    if home := os.environ.get("HOME"):
        return Path(home) / ".local" / "state" / "ef-wallet" / "agent.sock"
    return Path(tempfile.gettempdir()) / f"ef-wallet-{os.getuid()}" / "agent.sock"


def check_safe(path: Path) -> None:
    uid = os.getuid()
    try:
        d = os.lstat(path.parent)
        s = os.lstat(path)
    except FileNotFoundError:
        raise InboxError("the wallet isn't listening for agents: start it with `wallet --agent`") from None
    except OSError:
        raise InboxError("the wallet's agent socket can't be opened") from None
    if not stat.S_ISDIR(d.st_mode) or d.st_uid != uid or d.st_mode & 0o077:
        raise InboxError("the agent socket's directory isn't private to this user; nothing was sent")
    if not stat.S_ISSOCK(s.st_mode) or s.st_uid != uid:
        raise InboxError("the agent socket isn't a socket owned by this user; nothing was sent")


def parse_result(msg: object) -> dict:
    """The wallet's `result`, read strictly. Anything else is a protocol error."""
    if not isinstance(msg, dict) or msg.get("type") != "result":
        raise InboxError("the wallet sent something other than a result")
    if set(msg) - {"type", "outcome", "results", "message"} or "outcome" not in msg:
        raise InboxError("the wallet's result has the wrong fields")
    if msg["outcome"] not in OUTCOMES:
        raise InboxError("the wallet's result has an unknown outcome")
    results = msg.get("results", [])
    if not (isinstance(results, list) and len(results) <= 32 and all(
            isinstance(r, dict) and set(r) == {"intent", "code"}
            and all(isinstance(r[k], str) and WORD.fullmatch(r[k]) for k in r) for r in results)):
        raise InboxError("the wallet's result has bad results")
    message = msg.get("message", "")
    if not isinstance(message, str):
        raise InboxError("the wallet's result has a bad message")
    return {"outcome": msg["outcome"], "results": results, "message": message[:MAX_MESSAGE]}


def submit(script: str, user_text: str, timeout: float, path: Path | None = None,
           agent: dict | None = None) -> dict:
    """Hand one plan to the wallet and wait for its result. Raises InboxError.
    `agent`: `{"name", "key"}`, this server's identity (D158)."""
    path = path or socket_path()
    check_safe(path)
    agent = agent or {"name": "unnamed", "key": new_key()}
    line = json.dumps({"type": "plan", "version": VERSION, "script": script, "user_text": user_text,
                       "agent": {"name": clean_name(agent.get("name")), "key": agent["key"]}},
                      ensure_ascii=False, separators=(",", ":")).encode() + b"\n"
    if len(line) > MAX_LINE:
        raise InboxError("the plan is over the 1 MiB line limit")
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.settimeout(timeout)
        try:
            sock.connect(str(path))
            sock.sendall(line)
            raw = sock.makefile("rb").readline(MAX_LINE + 1)
        except TimeoutError:
            raise InboxError(f"no answer from the wallet within {int(timeout)} s; the user may still be "
                             "deciding, so check the wallet before trying again") from None
        except (ConnectionRefusedError, FileNotFoundError):
            raise InboxError("the wallet isn't listening for agents: start it with `wallet --agent`") from None
        except OSError:
            raise InboxError("the wallet's agent socket failed") from None
    if not raw:
        raise InboxError("the wallet closed the socket before answering; nothing more is known")
    if len(raw) > MAX_LINE:
        raise InboxError("the wallet sent a line over 1 MiB")
    try:
        msg = json.loads(raw)
    except ValueError:
        raise InboxError("the wallet sent a line that isn't JSON") from None
    return parse_result(msg)


__all__ = ["InboxError", "OUTCOMES", "check_safe", "clean_name", "new_key", "parse_result", "socket_path", "submit"]
