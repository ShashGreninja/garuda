"""The policy-engine layer's client: the daemon's Unix socket (docs/ENGINE-SOCKET.md).

One JSON object per line. `hello` -> `ready`; `submit` / `sequence` -> any number of
`prompt`s, then exactly one `done`; `query` -> `done` with `data`.

Rules this client keeps (ENGINE-SOCKET section 4):
- every prompt is answered by the user's own input through the UI, never by model output;
- the approval card is drawn from the engine's fields only (`render_card`);
- passwords are read without echo, sent once, never logged or kept;
- query rows and read results go to the user only, never back to a model.
"""
from __future__ import annotations

import base64
import itertools
import json
import logging
import socket
from dataclasses import dataclass

from ..core.errors import PipelineError
from ..ui import UI

log = logging.getLogger("pipeline.engine")
MAX_LINE = 1 << 20
PROTOCOL_VERSION = 1


@dataclass(frozen=True)
class Done:
    ok: bool
    code: str
    message: str
    data: object

    @classmethod
    def from_msg(cls, msg: dict) -> "Done":
        return cls(bool(msg.get("ok")), str(msg.get("code", "")), str(msg.get("message", "")), msg.get("data"))


class EngineClient:
    def __init__(self, path: str, ui: UI, timeout: float = 900.0):
        self.path = path
        self.ui = ui
        self.timeout = timeout
        self.sock: socket.socket | None = None
        self.buf = b""
        self.ready: dict | None = None
        self._ids = itertools.count(1)

    # ---- connection ---------------------------------------------------------------------------
    def connect(self) -> dict:
        if self.ready is not None:
            return self.ready
        try:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.settimeout(self.timeout)
            s.connect(self.path)
        except OSError as exc:
            raise PipelineError("E_ENGINE_UNREACHABLE", detail=type(exc).__name__) from None
        self.sock = s
        rid = self._send({"type": "hello", "version": PROTOCOL_VERSION})
        msg = self._recv()
        if msg.get("type") == "done":
            raise PipelineError("E_ENGINE_PROTOCOL", detail=f"hello refused: {msg.get('code')}")
        if msg.get("type") != "ready" or msg.get("re") != rid:
            raise PipelineError("E_ENGINE_PROTOCOL", detail="no ready after hello")
        self.ready = msg
        return msg

    def close(self) -> None:
        if self.sock is not None:
            try:
                self.sock.close()
            finally:
                self.sock, self.ready, self.buf = None, None, b""

    def _send(self, msg: dict) -> str:
        rid = f"c{next(self._ids)}"
        line = json.dumps({**msg, "id": rid}, separators=(",", ":")).encode() + b"\n"
        if len(line) > MAX_LINE:
            raise PipelineError("E_PAYLOAD_INVALID", detail="the request is over the engine's 1 MiB limit")
        try:
            self.sock.sendall(line)
        except OSError as exc:
            self.close()
            raise PipelineError("E_ENGINE_UNREACHABLE", detail=type(exc).__name__) from None
        return rid

    def _answer(self, prompt_id: str, answer: dict) -> None:
        line = json.dumps({"type": "answer", "id": f"c{next(self._ids)}", "re": prompt_id, "answer": answer},
                          separators=(",", ":")).encode() + b"\n"
        try:
            self.sock.sendall(line)
        except OSError as exc:
            self.close()
            raise PipelineError("E_ENGINE_UNREACHABLE", detail=type(exc).__name__) from None
        finally:
            del line

    def _recv(self) -> dict:
        while b"\n" not in self.buf:
            try:
                chunk = self.sock.recv(65536)
            except OSError as exc:
                self.close()
                raise PipelineError("E_ENGINE_UNREACHABLE", detail=type(exc).__name__) from None
            if not chunk:
                self.close()
                raise PipelineError("E_ENGINE_UNREACHABLE", detail="the engine closed the connection")
            self.buf += chunk
            if len(self.buf) > MAX_LINE + 1:
                self.close()
                raise PipelineError("E_ENGINE_PROTOCOL", detail="a line over 1 MiB")
        line, self.buf = self.buf.split(b"\n", 1)
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            raise PipelineError("E_ENGINE_PROTOCOL", detail="a line that isn't JSON") from None
        if not isinstance(msg, dict):
            raise PipelineError("E_ENGINE_PROTOCOL", detail="a line that isn't an object")
        return msg

    # ---- requests -------------------------------------------------------------------------------
    def query(self, what: str, **fields) -> Done:
        self.connect()
        rid = self._send({"type": "query", "query": {"what": what, **fields}})
        return self._until_done(rid)

    def submit(self, request: dict, attachments: list[tuple[str, bytes]] = ()) -> Done:
        self.connect()
        msg = {"type": "submit", "request": request}
        if attachments:
            msg["attachments"] = [_attachment(n, b) for n, b in attachments]
        rid = self._send(msg)
        return self._until_done(rid)

    def sequence(self, steps: list[tuple[dict, list[tuple[str, bytes]]]]) -> Done:
        self.connect()
        wire = []
        for request, files in steps:
            step = {"request": request}
            if files:
                step["attachments"] = [_attachment(n, b) for n, b in files]
            wire.append(step)
        rid = self._send({"type": "sequence", "steps": wire})
        return self._until_done(rid)

    def _until_done(self, rid: str) -> Done:
        while True:
            msg = self._recv()
            kind = msg.get("type")
            if kind == "done":
                if msg.get("re") not in (rid, ""):
                    log.warning("done for another request ignored")
                    continue
                return Done.from_msg(msg)
            if kind == "prompt":
                if msg.get("re") != rid:
                    raise PipelineError("E_ENGINE_PROTOCOL", detail="a prompt for another request")
                self._handle_prompt(msg.get("id", ""), msg.get("prompt") or {})
                continue
            raise PipelineError("E_ENGINE_PROTOCOL", detail=f"unexpected message type {str(kind)[:20]}")

    # ---- prompts: only the user answers -----------------------------------------------------------
    def _handle_prompt(self, pid: str, prompt: dict) -> None:
        kind = prompt.get("kind")
        tries = prompt.get("wrong_tries") or 0
        retry = f" (wrong tries so far: {tries})" if tries else ""
        if kind == "approve":
            self.ui.show("Approve this payment (drawn by the policy engine)", render_card(prompt.get("card") or {}))
            pw = self.ui.secret(f"Keystore password to approve and sign{retry}")
            self._answer(pid, {"kind": "secret", "secret": pw} if pw else {"kind": "cancel"})
        elif kind == "password":
            lines = [str(prompt.get("reason", ""))] + [str(d) for d in prompt.get("details") or []]
            self.ui.show("The policy engine needs the policy password", "\n".join(lines))
            pw = self.ui.secret(f"Policy password{retry}")
            self._answer(pid, {"kind": "secret", "secret": pw} if pw else {"kind": "cancel"})
        elif kind == "keystore_password":
            pw = self.ui.secret(f"Keystore password for wallet {prompt.get('wallet', '')}{retry}")
            self._answer(pid, {"kind": "secret", "secret": pw} if pw else {"kind": "cancel"})
        elif kind == "new_password":
            pw = self.ui.secret("New policy password (8+ characters)")
            self._answer(pid, {"kind": "secret", "secret": pw} if pw else {"kind": "cancel"})
        elif kind == "confirm":
            lines = [f"{ln.get('text', '')}{'  [needs the policy password]' if ln.get('needs_password') else ''}"
                     for ln in prompt.get("lines") or []]
            ok = self.ui.confirm("The policy engine asks you to confirm:", lines)
            self._answer(pid, {"kind": "yes" if ok else "no"})
        elif kind == "stuck":
            self.ui.show("A payment is stuck", "\n".join(str(x) for x in prompt.get("lines") or []))
            choices = [str(c) for c in prompt.get("choices") or []]
            idx = self.ui.choose("What should the engine do?", choices) if choices else None
            self._answer(pid, {"kind": "choice", "choice": choices[idx] if idx is not None else "stop"})
        else:
            self._answer(pid, {"kind": "cancel"})


def render_card(card: dict) -> str:
    """The approval card as text, from the engine's fields only."""
    out = [f"Network: {card.get('network')} (chain {card.get('chain_id')})",
           f"From: {card.get('payer_name')} {card.get('payer_address')}  balance {card.get('balance_eth')} ETH"]
    for i, p in enumerate(card.get("payments") or [], start=1):
        who = p.get("payee_name") or "(unsaved address)"
        caps = []
        if p.get("tx_cap_eth"):
            caps.append(f"tx cap {p['tx_cap_eth']}")
        if p.get("weekly_cap_eth"):
            caps.append(f"weekly cap {p['weekly_cap_eth']}, this week {p.get('week_total_eth')}")
        flag = "  OVER CAP" if p.get("over_cap") else ""
        tag = f"  tag: {p.get('tag')}" if p.get("tag") else ""
        if p.get("suggested_tag"):
            tag += f" (suggested: {p['suggested_tag']})"
        out.append(f"  {i}. {who} {p.get('payee_address')}  {p.get('amount_eth')} ETH"
                   f"{'  [' + '; '.join(caps) + ']' if caps else ''}{flag}{tag}"
                   f"{'' if p.get('saved') else '  NOT A SAVED PAYEE'}")
    out.append(f"Total: {card.get('total_eth')} ETH, max fee {card.get('max_fee_eth')} ETH")
    for f in card.get("files") or []:
        out.append(f"File: {f}")
    for n in card.get("notes") or []:
        out.append(f"Note: {n}")
    return "\n".join(out)


def _attachment(name: str, data: bytes) -> dict:
    return {"filename": name, "content": base64.b64encode(data).decode()}


__all__ = ["Done", "EngineClient", "render_card"]
