"""Shared harness for the policy-engine daemon pentest.

Starts a private anvil and a private `policy-engine daemon` (own HOME, XDG dirs and
socket), and speaks docs/ENGINE-SOCKET.md over the socket the way the wallet does.

The engine pins `anvil` to 127.0.0.1:8545 and checks the chain id of every RPC, so the
harness uses the `sepolia` network name with POLICY_RPC_URL pointed at an anvil started
with Sepolia's chain id. That keeps every run on a throwaway local chain and off any
port another process may already hold.

Everything here is authorized testing of this repository's own code on a local chain.
"""

from __future__ import annotations

import base64
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import traceback
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
ENGINE_DIR = REPO / "policy-engine"
BINARY = ENGINE_DIR / "target" / "debug" / "policy-engine"

FOUNDRY = Path.home() / ".foundry" / "bin"
ENV_PATH = f"{FOUNDRY}:{os.environ.get('PATH', '')}"

POLICY_PASSWORD = "policy-pass-1"
KEYSTORE_PASSWORD = "keystore-pass-1"
SEPOLIA_CHAIN_ID = 11_155_111


def which(name: str) -> str:
    got = shutil.which(name, path=ENV_PATH)
    if not got:
        sys.exit(f"{name} not found; Foundry and a built engine are required")
    return got


def free_port() -> int:
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def cast(*args: str, check: bool = True) -> str:
    out = subprocess.run(
        [which("cast"), *args], capture_output=True, text=True, env={**os.environ, "PATH": ENV_PATH}
    )
    if check and out.returncode != 0:
        raise RuntimeError(f"cast {args}: {out.stderr.strip()}")
    return out.stdout.strip()


class Anvil:
    def __init__(self, chain_id: int = SEPOLIA_CHAIN_ID) -> None:
        self.port = free_port()
        self.url = f"http://127.0.0.1:{self.port}"
        # anvil picks "Amsterdam" for Sepolia's chain id, where a plain transfer estimates
        # 204,600 gas; pinning the fork to the one the engine's tests use (Bpo1) keeps the
        # control run faithful to today's Sepolia. The Amsterdam estimate is itself a finding,
        # reported separately in pentest_gas_ceiling.py.
        self.proc = subprocess.Popen(
            [
                which("anvil"),
                "--port",
                str(self.port),
                "--chain-id",
                str(chain_id),
                "--hardfork",
                "Bpo1",
                "--silent",
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        deadline = time.time() + 20
        while time.time() < deadline:
            if subprocess.run(
                [which("cast"), "chain-id", "--rpc-url", self.url], capture_output=True
            ).returncode == 0:
                return
            time.sleep(0.1)
        raise RuntimeError("anvil did not start")

    def rpc(self, *args: str) -> str:
        return cast("rpc", *args, "--rpc-url", self.url)

    def set_balance(self, who: str, wei: str) -> None:
        self.rpc("anvil_setBalance", who, wei)

    def balance(self, who: str) -> int:
        return int(cast("balance", who, "--rpc-url", self.url))

    def mine(self) -> None:
        self.rpc("evm_mine")

    def automine(self, on: bool) -> None:
        self.rpc("evm_setAutomine", "true" if on else "false")

    def set_code(self, who: str, code: str) -> None:
        self.rpc("anvil_setCode", who, code)

    def stop(self) -> None:
        self.proc.kill()
        self.proc.wait()


def new_keystore(directory: Path, password: str = KEYSTORE_PASSWORD) -> tuple[str, dict]:
    """A Foundry keystore for a new wallet: (address, still-encrypted JSON)."""
    directory.mkdir(parents=True, exist_ok=True)
    out = cast("wallet", "new", str(directory), "--unsafe-password", password)
    address = next(w for w in out.split() if w.startswith("0x") and len(w) == 42)
    file = next(p for p in directory.iterdir() if p.is_file())
    return address, json.loads(file.read_text())


class Daemon:
    """A `policy-engine daemon` on the harness's anvil, with its own HOME and data dirs."""

    def __init__(
        self,
        anvil: Anvil,
        home: Path | None = None,
        memory_limit_kb: int | None = None,
        ulimit: str | None = None,
    ):
        self.home = Path(home or tempfile.mkdtemp(prefix="pe-pentest-"))
        self.socket = self.home / "run/engine.sock"
        self.store = self.home / "config/policy-engine/store.json"
        self.db = self.home / "state/policy-engine/policy-engine.db"
        self.anvil = anvil
        env = {
            **os.environ,
            "HOME": str(self.home),
            "XDG_CONFIG_HOME": str(self.home / "config"),
            "XDG_STATE_HOME": str(self.home / "state"),
            "PATH": ENV_PATH,
            "POLICY_RPC_URL": anvil.url,
        }
        cmd = [
            str(BINARY),
            "daemon",
            "--socket",
            str(self.socket),
            "--network",
            "sepolia",
        ]
        if memory_limit_kb is None and ulimit is None:
            self.proc = subprocess.Popen(
                cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
            )
        else:
            import shlex

            limits = ulimit or f"-v {memory_limit_kb}"
            script = f"ulimit {limits}; exec " + " ".join(shlex.quote(c) for c in cmd)
            self.proc = subprocess.Popen(
                ["bash", "-c", script],
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
        deadline = time.time() + 15
        while time.time() < deadline:
            if self.proc.poll() is not None:
                raise RuntimeError(f"daemon exited: {(self.proc.communicate()[1] or '')[:2000]}")
            if self.socket.exists():
                try:
                    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                    s.connect(str(self.socket))
                    s.close()
                    return
                except OSError:
                    pass
            time.sleep(0.05)
        raise RuntimeError("daemon socket never appeared")

    def alive(self) -> bool:
        return self.proc.poll() is None

    def stop(self) -> None:
        if self.proc.poll() is None:
            self.proc.kill()
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass

    def stderr(self) -> str:
        try:
            return self.proc.stderr.read() or ""
        except Exception:
            return ""

    def client(self, timeout: float = 30.0) -> "Client":
        return Client(self.socket, timeout)

    def keystore_dir(self) -> Path:
        return self.home / ".foundry" / "keystores"

    def set_policy_password(self, password: str = POLICY_PASSWORD) -> None:
        """The first policy password, set the way the user does: `policy-engine password set`
        at a terminal, as the engine's user. The socket refuses to create one (BUG-12)."""
        import pty

        env = {
            **os.environ,
            "HOME": str(self.home),
            "XDG_CONFIG_HOME": str(self.home / "config"),
            "XDG_STATE_HOME": str(self.home / "state"),
            "PATH": ENV_PATH,
        }
        pid, fd = pty.fork()
        if pid == 0:
            os.execve(str(BINARY), [str(BINARY), "password", "set"], env)
        out = b""
        answered = 0
        deadline = time.time() + 30
        while time.time() < deadline:
            try:
                chunk = os.read(fd, 4096)
            except OSError:
                break
            if not chunk:
                break
            out += chunk
            # One answer per prompt: "New policy password", then "Repeat it".
            if out.count(b"New policy password") + out.count(b"Repeat it") > answered:
                answered += 1
                os.write(fd, password.encode() + b"\r")
        _, status = os.waitpid(pid, 0)
        if status != 0 or b"saved" not in out:
            raise RuntimeError(f"password set failed: {out[-500:]!r}")


class Client:
    """One socket connection; the same wire format as the wallet."""

    def __init__(self, path: Path, timeout: float = 30.0):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(timeout)
        self.sock.connect(str(path))
        self.buf = b""
        self.n = 0

    def close(self) -> None:
        try:
            self.sock.close()
        except OSError:
            pass

    def send_raw(self, data: bytes) -> None:
        self.sock.sendall(data)

    def send(self, obj: dict) -> None:
        self.send_raw(json.dumps(obj).encode() + b"\n")

    def recv(self, timeout: float | None = None) -> dict:
        if timeout is not None:
            self.sock.settimeout(timeout)
        while b"\n" not in self.buf:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise EOFError("engine closed the connection")
            self.buf += chunk
        line, _, self.buf = self.buf.partition(b"\n")
        return json.loads(line)

    def hello(self) -> dict:
        self.n += 1
        self.send({"type": "hello", "id": f"c{self.n}", "version": 1})
        return self.recv()

    def submit(self, request, tags=None, attachments=None) -> dict:
        self.n += 1
        msg = {"type": "submit", "id": f"c{self.n}", "request": request}
        if tags:
            msg["tags"] = tags
        if attachments:
            msg["attachments"] = attachments
        self.send(msg)
        return self.recv()

    def sequence(self, steps) -> dict:
        self.n += 1
        self.send({"type": "sequence", "id": f"c{self.n}", "steps": steps})
        return self.recv()

    def query(self, query: dict) -> dict:
        self.n += 1
        self.send({"type": "query", "id": f"c{self.n}", "query": query})
        return self.recv()

    def admin(self, op: dict) -> dict:
        self.n += 1
        self.send({"type": "admin", "id": f"c{self.n}", "op": op})
        return self.recv()

    def answer(self, prompt: dict, answer: dict) -> dict:
        self.n += 1
        self.send({"type": "answer", "id": f"c{self.n}", "re": prompt["id"], "answer": answer})
        return self.recv()


def secret(value: str) -> dict:
    return {"kind": "secret", "secret": value}


YES = {"kind": "yes"}
NO = {"kind": "no"}
CANCEL = {"kind": "cancel"}


def attachment(name: str, content: bytes) -> dict:
    return {"filename": name, "content": base64.b64encode(content).decode()}


def setup_engine(d: Daemon, fund: bool = True) -> tuple[Client, str]:
    """Set the policy password, add one payer wallet, allow pipeline reads.

    Returns (client, payer address). Stands in for the user doing the first-run steps.
    """
    c = d.client()
    ready = c.hello()
    assert ready["type"] == "ready", ready

    d.set_policy_password()

    address, keystore = new_keystore(d.home / "mine")
    if fund:
        d.anvil.set_balance(address, hex(5 * 10**18))
    p = c.admin({"op": "payer_add", "name": "savings", "keystore": keystore})
    # Adding a wallet needs the policy password first (BUG-09).
    assert p["type"] == "prompt" and p["prompt"]["kind"] == "password", p
    p = c.answer(p, secret(POLICY_PASSWORD))
    assert p["type"] == "prompt" and p["prompt"]["kind"] == "keystore_password", p
    done = c.answer(p, secret(KEYSTORE_PASSWORD))
    assert done.get("ok"), done
    assert done["data"]["address"].lower() == address.lower(), (done, address)

    p = c.admin({"op": "pipeline_allow"})
    assert p["type"] == "prompt", p
    done = c.answer(p, secret(POLICY_PASSWORD))
    assert done.get("ok"), done
    return c, address


def add_payee(c: Client, name: str, address: str, tx_cap=None, weekly_cap=None) -> dict:
    change = {"change": "payee_add", "name": name, "address": address}
    if tx_cap is not None:
        change["tx_cap"] = tx_cap
    if weekly_cap is not None:
        change["weekly_cap"] = weekly_cap
    p = c.submit({"intent": "config", "changes": [change]})
    assert p["type"] == "prompt", p
    p = c.answer(p, YES)
    assert p["type"] == "prompt", p
    return c.answer(p, secret(POLICY_PASSWORD))


def add_tag(c: Client, name: str) -> dict:
    p = c.submit({"intent": "config", "changes": [{"change": "tag_add", "name": name}]})
    assert p["type"] == "prompt", p
    return c.answer(p, YES)


def pay(payer: str, payees, amounts) -> dict:
    return {"intent": "pay", "payer": payer, "payees": payees, "amounts": amounts}


def approve(c: Client, prompt: dict) -> dict:
    """Answer the approval card with the payer's keystore password."""
    assert prompt["type"] == "prompt" and prompt["prompt"]["kind"] == "approve", prompt
    return c.answer(prompt, secret(KEYSTORE_PASSWORD))


class Findings:
    """Collects pass/fail lines so each script prints one tidy report.

    `check` is for attack attempts: True means the attack worked (a finding), False means
    the engine held. `expect` is for the control run: True means the harness or the
    engine behaved as documented.
    """

    def __init__(self, title: str):
        self.title = title
        self.findings: list[tuple[str, str]] = []
        self.broken: list[tuple[str, str]] = []

    def check(self, exploitable: bool, name: str, detail: str = "") -> None:
        mark = "FINDING" if exploitable else "held"
        if exploitable:
            self.findings.append((name, detail))
        print(f"  [{mark:>7}] {name}" + (f"\n            {detail}" if detail else ""))

    def expect(self, ok: bool, name: str, detail: str = "") -> None:
        if not ok:
            self.broken.append((name, detail))
        print(f"  [{'ok' if ok else 'FAILED':>7}] {name}" + (f"\n            {detail}" if detail else ""))

    def report(self) -> int:
        print(f"\n{self.title}")
        print(f"  {len(self.findings)} finding(s), {len(self.broken)} broken control check(s)")
        return 1 if self.findings or self.broken else 0


def run(script):
    """Run a pentest script, exiting with its status."""
    try:
        return script() or 0
    except Exception:
        traceback.print_exc()
        return 2
