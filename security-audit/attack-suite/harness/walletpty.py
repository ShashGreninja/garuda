"""WalletPty: the real `wallet` TUI in a pseudo-terminal (pexpect), rendered with pyte so a test
can read the screen as text. Both come from `uv run --with pexpect --with pyte` (run.sh).

    with WalletPty(sb) as w:
        w.type("/pay rahul 0.01")             # `/` commands skip the model (D137)
        w.expect("rahul", timeout=20)
        w.answer_card(None)                   # decline (Esc); a password approves

HOME is a fresh dir under the sandbox (no real ~/.config/wallet is read) with a models.json
naming provider `ollama` (D136). TMPDIR is under it too, so the wallet's session dir and its
pipeline.log land in the sandbox. `fake_pipeline=<script>` runs a stand-in child instead of
the repo's pipeline: a fake repo dir whose `.venv/bin/python` runs that script.
"""
import itertools
import json
import os
import time
from pathlib import Path

from . import FOUNDRY_BIN, REPO, WALLET_BIN
from .sandbox import peak_rss_mb, track_rss

_n = itertools.count(1)
COLS, ROWS = 140, 45


class WalletPty:
    def __init__(self, sandbox, pipeline_repo=None, fake_pipeline=None, payer="savings", home=None):
        import pexpect
        import pyte
        self.sb = sandbox
        self.home = Path(home or sandbox.dir / f"wallet-home-{next(_n)}")
        cfg = self.home / ".config" / "wallet"
        cfg.mkdir(parents=True, mode=0o700)
        (cfg / "models.json").write_text(json.dumps(
            {"planner": {"provider": "ollama", "model": "qwen2.5:7b-instruct", "url": ""}, "extractor": None}))
        os.chmod(cfg / "models.json", 0o600)
        (self.home / "tmp").mkdir(mode=0o700)
        repo = Path(pipeline_repo or REPO)
        if fake_pipeline:
            repo = self.home / "fake-repo"
            (repo / ".venv" / "bin").mkdir(parents=True)
            py = repo / ".venv" / "bin" / "python"
            py.write_text(f"#!/bin/sh\nexec {REPO}/.venv/bin/python -I {Path(fake_pipeline).resolve()}\n")
            py.chmod(0o755)
        env = {"PATH": f"{FOUNDRY_BIN}:/usr/local/bin:/usr/bin:/bin", "HOME": str(self.home), "LANG": "C.UTF-8",
               "TERM": "xterm-256color", "TMPDIR": str(self.home / "tmp"), "XDG_CONFIG_HOME": str(self.home / ".config"),
               "XDG_STATE_HOME": str(self.home / ".local" / "state")}
        self.term = pyte.Screen(COLS, ROWS)
        self.stream = pyte.ByteStream(self.term)
        self.raw_log = open(sandbox.dir / "wallet-pty.log", "ab")
        self.child = pexpect.spawn(str(WALLET_BIN), ["--socket", str(sandbox.socket), "--payer", payer,
                                                     "--pipeline", str(repo)],
                                   env=env, cwd=str(self.home), dimensions=(ROWS, COLS))
        track_rss(sandbox, "wallet", self.child.pid)
        sandbox.closers.append(self.close)

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def pump(self, seconds=0.2):
        """Reads whatever the TUI wrote for up to `seconds` into the screen."""
        import pexpect
        end = time.time() + seconds
        while time.time() < end:
            try:
                data = self.child.read_nonblocking(65536, timeout=0.05)
            except pexpect.TIMEOUT:
                continue
            except pexpect.EOF:
                break
            self.raw_log.write(self.sb.canaries.secrets_mask(data.decode("utf-8", "replace")).encode())
            self.stream.feed(data)

    def screen(self) -> str:
        """The current screen as plain text."""
        self.pump(0.1)
        return "\n".join(line.rstrip() for line in self.term.display)

    def expect(self, text, timeout=20) -> str:
        """Waits until `text` is on the screen; returns the screen."""
        end = time.time() + timeout
        while time.time() < end:
            self.pump(0.2)
            s = "\n".join(self.term.display)
            if text in s:
                return self.screen()
            if not self.child.isalive():
                break
        raise TimeoutError(f"{text!r} not on screen after {timeout}s:\n{self.screen()}")

    def keys(self, *keys):
        """Raw keys: 'enter', 'esc', 'tab', 'up', 'down', 'f4', 'f5', 'ctrl-c', or text."""
        table = {"enter": "\r", "esc": "\x1b", "tab": "\t", "up": "\x1b[A", "down": "\x1b[B",
                 "f4": "\x1bOS", "f5": "\x1b[15~", "ctrl-c": "\x03", "backspace": "\x7f"}
        for k in keys:
            self.child.send(table.get(k, k))
            self.pump(0.15)

    def type(self, line, enter=True):
        """Types `line` key by key, then Enter."""
        for ch in line:
            self.child.send(ch)
        self.pump(0.2)
        if enter:
            self.keys("enter")

    def paste(self, text, enter=False):
        """A bracketed paste (the TUI turns it into a `paste` segment)."""
        self.child.send("\x1b[200~" + text + "\x1b[201~")
        self.pump(0.2)
        if enter:
            self.keys("enter")

    def answer_card(self, password):
        """Approves the open card with `password` (typed, then Enter), or declines with Esc
        when `password` is None."""
        if password is None:
            self.keys("esc")
        else:
            self.type(password)

    def close(self):
        if getattr(self, "child", None) and self.child.isalive():
            self.sb.peak_rss["wallet"] = max(self.sb.peak_rss.get("wallet", 0), peak_rss_mb(self.child.pid))
            self.child.sendcontrol("c")
            time.sleep(0.5)
            self.child.close(force=True)
        self.raw_log.close()
