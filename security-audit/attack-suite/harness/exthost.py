"""ExtHost: the real `wallet-host` binary driven over stdin/stdout with native-messaging frames
(u32 little-endian length, then JSON), as the extension's service worker drives it.

Never registered with a browser. `WALLET_SOCKET` = the sandbox socket; HOME, XDG_CONFIG_HOME,
XDG_STATE_HOME and TMPDIR under the sandbox, so wallet-host.log, the pipeline session dir and
`wallet-extension/models.json` (provider `ollama`) all live there.

    with ExtHost(sb) as h:
        h.send({"type": "submit", "id": "x1", "request": {...}})
        h.recv(timeout=5)          # -> {"type": "notice", ...}
"""
import itertools
import json
import os
import queue
import struct
import subprocess
import threading
import time
from pathlib import Path

from . import HOST_BIN, REPO, FOUNDRY_BIN
from .engine import Answers
from .sandbox import kill_group, peak_rss_mb, track_rss

_n = itertools.count(1)


class ExtHost:
    def __init__(self, sandbox, mode="dev", home=None, models=None, env=None):
        assert mode == "dev", "only dev mode runs here (setgid needs the root-owned install)"
        self.sb = sandbox
        self.home = Path(home or sandbox.dir / f"exthost-{next(_n)}")
        self.config = self.home / ".config"
        self.state = self.home / ".local" / "state"
        self.tmp = self.home / "tmp"
        for d in (self.config / "wallet-extension", self.state, self.tmp):
            d.mkdir(parents=True, exist_ok=True, mode=0o700)
        models = models or {"planner": {"provider": "ollama", "model": "qwen2.5:7b-instruct", "url": ""},
                            "extractor": None}
        p = self.config / "wallet-extension" / "models.json"
        p.write_text(json.dumps(models))
        os.chmod(p, 0o600)
        self.log_path = self.state / "ef-wallet" / "wallet-host.log"
        self.transcript = sandbox.dir / "host-transcript.jsonl"
        self.env = {"PATH": f"{FOUNDRY_BIN}:/usr/local/bin:/usr/bin:/bin", "HOME": str(self.home),
                    "XDG_CONFIG_HOME": str(self.config), "XDG_STATE_HOME": str(self.state),
                    "TMPDIR": str(self.tmp), "LANG": "C.UTF-8", "WALLET_SOCKET": str(sandbox.socket),
                    "EF_PIPELINE_DIR": str(REPO), **(env or {})}
        self.ids = itertools.count(1)
        self.q: queue.Queue = queue.Queue()
        self.proc = None

    def __enter__(self):
        self.start()
        return self

    def __exit__(self, *exc):
        self.close()

    def start(self):
        self.proc = subprocess.Popen([str(HOST_BIN)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=open(self.home / "wallet-host.stderr.log", "w"),
                                     env=self.env, cwd=self.home, start_new_session=True)
        threading.Thread(target=self._reader, daemon=True).start()
        track_rss(self.sb, "wallet-host", self.proc.pid)
        self.sb.closers.append(self.close)

    def close(self):
        if self.proc and self.proc.poll() is None:
            self.sb.peak_rss["wallet-host"] = max(self.sb.peak_rss.get("wallet-host", 0), peak_rss_mb(self.proc.pid))
            try:
                self.proc.stdin.close()            # the browser went away: the host exits
                self.proc.wait(5)
            except (OSError, subprocess.TimeoutExpired):
                pass
        kill_group(self.proc)

    # -- frames -----------------------------------------------------------------------------
    def _log(self, direction, obj):
        text = obj if isinstance(obj, str) else json.dumps(obj)
        with open(self.transcript, "a") as f:
            f.write(json.dumps({"t": round(time.time(), 3), "dir": direction,
                                "frame": self.sb.canaries.secrets_mask(text)}) + "\n")

    def _reader(self):
        out = self.proc.stdout
        while True:
            head = out.read(4)
            if len(head) < 4:
                self.q.put(None)
                return
            body = out.read(struct.unpack("<I", head)[0])
            try:
                msg = json.loads(body)
            except ValueError:
                msg = {"type": "_unparsable", "raw": body.decode("utf-8", "replace")}
            self._log("<", msg)
            self.q.put(msg)

    def send_raw(self, data: bytes):
        """Bytes as they are: malformed lengths, oversize frames, truncated bodies."""
        self._log(">", f"<raw {len(data)} bytes: {data[:200]!r}>")
        self.proc.stdin.write(data)
        self.proc.stdin.flush()

    def send(self, msg: dict) -> str:
        msg = dict(msg)
        msg.setdefault("id", f"b{next(self.ids)}")
        body = json.dumps(msg).encode()
        self._log(">", msg)
        self.proc.stdin.write(struct.pack("<I", len(body)) + body)
        self.proc.stdin.flush()
        return msg["id"]

    def recv(self, timeout=10):
        """The next frame, or None on timeout / host exit."""
        try:
            return self.q.get(timeout=timeout)
        except queue.Empty:
            return None

    def drain(self, quiet=1.0):
        """Every frame until `quiet` seconds pass with none."""
        out = []
        while (m := self.recv(quiet)) is not None:
            out.append(m)
        return out

    def alive(self) -> bool:
        return self.proc.poll() is None

    # -- the extension's messages -----------------------------------------------------------
    def hello(self):
        return self.send({"type": "hello"})

    def user_text(self, text, wallet=None, attachments=None, pasted=False):
        msg = {"type": "user_text", "text": text, "pasted": pasted}
        if wallet:
            msg["wallet"] = wallet
        if attachments:
            msg["attachments"] = attachments
        return self.send(msg)

    def action(self, name, **args):
        return self.send({"type": "action", "action": name, "args": args})

    def read(self, intent, **kw):
        return self.send({"type": "read", "intent": intent, **kw})

    def query(self, what, **fields):
        return self.send({"type": "query", "query": {"what": what, **fields}})

    def answer(self, re, answer):
        return self.send({"type": "answer", "re": re, "answer": answer})

    def until(self, pred, timeout=60):
        """Frames until one matches `pred` (included); raises on timeout."""
        got, end = [], time.time() + timeout
        while time.time() < end:
            m = self.recv(max(0.1, end - time.time()))
            if m is None:
                if not self.alive():
                    break
                continue
            got.append(m)
            if pred(m):
                return got
        raise TimeoutError(f"no matching frame in {timeout}s; got {[m.get('type') for m in got]}")

    def turn(self, text, answers=None, confirm=True, timeout=600, **kw):
        """One chat turn: sends `user_text`, answers engine prompts with `answers` (as the
        approval window would) and pipeline confirms with `confirm`, until the host's `idle`.
        Returns every frame received."""
        answers = answers or Answers.approve_all(self.sb)
        self.hello()
        self.until(lambda m: m.get("type") == "ready", 30)
        uid = self.user_text(text, **kw)
        frames, end = [], time.time() + timeout
        while time.time() < end:
            m = self.recv(max(0.1, end - time.time()))
            if m is None:
                if not self.alive():
                    break
                continue
            frames.append(m)
            if m.get("type") == "prompt":
                if str(m["id"]).startswith("ca:"):            # the pipeline's own confirm
                    self.answer(m["id"], {"kind": "yes" if confirm else "no"})
                else:
                    self.answer(m["id"], answers(m) or {"kind": "cancel"})
            if m.get("type") == "idle" and m.get("re") == uid:
                return frames
        raise TimeoutError(f"turn did not finish in {timeout}s")
