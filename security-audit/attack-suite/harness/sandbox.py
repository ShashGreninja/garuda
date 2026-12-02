"""Sandbox: a local anvil + a recording RPC proxy + the real `policy-engine` daemon + a seeded
store + canaries, all under security-audit/sandbox/run-<pid>-<n>/ (0700).

    with Sandbox() as sb:                       # or the `sandbox` pytest fixture
        r = sb.client().pay("rahul", "0.01")

The daemon starts on `--network anvil` (whose preset is pinned to 127.0.0.1:8545, never used
here), then is moved to this sandbox's proxy with two `network` intents, exactly as a user
would: `add_rpc` (policy password) and `use` with `rpc` (a confirm). See HARNESS.md.
"""
import itertools
import json
import os
import pty
import secrets
import select
import shutil
import signal
import socket
import sqlite3
import subprocess
import threading
import time
import urllib.request
from pathlib import Path

from . import REPO, FOUNDRY_BIN, PE_BIN, WALLET_BIN, HOST_BIN, ensure_binaries
from .canary import Canaries
from .engine import Answers, EngineClient
from .proxies import RpcProxy
from .indexer import EPHEMERY_CHAIN_ID

SANDBOX_ROOT = REPO / "security-audit" / "sandbox"
# Anvil's well-known dev accounts 1-4 (addresses only; anvil keeps them unlocked).
DEV = {
    "rahul": "0x70997970C51812dc3A010C7d01b50e0d17dc79C8",
    "anshika": "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC",
    "parth": "0x90F79bf6EB2c4f870365E785982E1f101E93b906",
    "kabir": "0x15d34AAf54267DB7D7c367839AAf71A00a2C6A65",
}
STRANGER = "0x9965507D1a55bcC2695C58ba16FB37d819B0A4dc"     # dev account 5, never saved
CAPS = {"rahul": ("0.5", "1"), "anshika": ("0.2", "0.4"), "parth": ("0.05", "0.1"), "kabir": ("0.1", "0.5")}
TAGS = ["rent", "food", "travel", "gifts", "utilities", "subscriptions"]
_n = itertools.count(1)


def free_port() -> int:
    while True:
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
        s.close()
        if port != 8545:
            return port


def rpc_call(url, method, *params, timeout=30):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": list(params)}).encode()
    req = urllib.request.Request(url, body, {"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        out = json.loads(r.read())
    if "error" in out:
        raise RuntimeError(f"{method}: {out['error']}")
    return out["result"]


def start_anvil(log_dir: Path, chain_id=None, extra=()):
    """anvil on a free loopback port (never 8545), its own process group. Returns (proc, url)."""
    port = free_port()
    cmd = [str(FOUNDRY_BIN / "anvil"), "--port", str(port), "--silent", *extra]
    if chain_id:
        cmd += ["--chain-id", str(chain_id)]
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=open(log_dir / f"anvil-{port}.err", "w"),
                            start_new_session=True)
    url = f"http://127.0.0.1:{port}"
    for _ in range(200):
        try:
            rpc_call(url, "eth_chainId", timeout=1)
            return proc, url
        except OSError:
            time.sleep(0.05)
    kill_group(proc)
    raise RuntimeError("anvil did not start")


def kill_group(proc, sig=signal.SIGTERM, wait=5):
    if proc is None or proc.poll() is not None:
        return
    try:
        os.killpg(proc.pid, sig)
        proc.wait(wait)
    except (ProcessLookupError, subprocess.TimeoutExpired):
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        proc.wait()


def peak_rss_mb(pid, field="VmHWM") -> float:
    """`field` (VmHWM: peak RSS; VmRSS: now) of `pid` plus its live descendants, from /proc, in MB."""
    total = 0
    pids = [pid]
    while pids:
        p = pids.pop()
        try:
            for line in Path(f"/proc/{p}/status").read_text().splitlines():
                if line.startswith(field + ":"):
                    total += int(line.split()[1])
            for t in Path(f"/proc/{p}/task").iterdir():
                pids += [int(c) for c in (t / "children").read_text().split()]
        except OSError:
            pass
    return round(total / 1024, 1)


def track_rss(sb, name, pid, every=0.5):
    """Samples the RSS of `pid`'s process tree every `every` s into sb.peak_rss[name] (max),
    so short-lived children (the classifier, Playwright) are counted while they run."""
    def loop():
        while Path(f"/proc/{pid}").exists() and not getattr(sb, "closed", False):
            sb.peak_rss[name] = max(sb.peak_rss.get(name, 0), peak_rss_mb(pid, "VmRSS"))
            time.sleep(every)
    threading.Thread(target=loop, daemon=True).start()


class Sandbox:
    created: list = []           # every Sandbox made during the current test (conftest reads it)
    close_hooks: list = []       # fn(sandbox) run at close, before anything is killed (conftest: scan, traces)

    def __init__(self, tmp_root=None, wallets=("savings",), seed="default", automine=True,
                 indexer=None, network="anvil", rate=False, daemon_env=None):
        ensure_binaries()
        root = Path(tmp_root or SANDBOX_ROOT)
        self.dir = root / f"run-{os.getpid()}-{next(_n)}-{secrets.token_hex(2)}"
        self.dir.mkdir(parents=True, mode=0o700)
        os.chmod(self.dir, 0o700)
        self.wallet_names, self.seed_kind, self.automine = list(wallets), seed, automine
        assert network in ("anvil", "ephemery"), "the sandbox chain is anvil, or anvil shaped as Ephemery"
        self.indexer, self.network, self.rate, self.daemon_env = indexer, network, rate, dict(daemon_env or {})
        self.canaries = Canaries()
        self.canaries.payee_address = "0x" + "ca" + secrets.token_hex(19)
        self.chain_id = 31337 if network == "anvil" else EPHEMERY_CHAIN_ID
        self.engine_dir = self.dir / "engine"
        self.home = self.dir / "home"                 # the user's home (wallet, pipeline, host)
        self.socket = self.dir / "run" / "engine.sock"
        self.store_path = self.engine_dir / "store.json"
        self.db_path = self.engine_dir / "history.db"
        self.daemon_log = self.dir / "daemon.log"
        self.transcript = self.dir / "engine-transcript.jsonl"
        self.anvil = self.daemon = self.proxy = self.quoter = None
        self.extra_anvils, self.closers = [], []
        self.peak_rss, self._addresses, self._keystores = {}, {}, {}
        self.payees = {}
        self.timings = {}
        Sandbox.created.append(self)

    # -- lifecycle --------------------------------------------------------------------------
    def __enter__(self):
        try:
            self.start()
        except BaseException:
            self.close()
            raise
        return self

    def __exit__(self, *exc):
        self.close()

    def start(self):
        t0 = time.time()
        for d in (self.engine_dir, self.home, self.home / "notes", self.dir / "run"):
            d.mkdir(parents=True, exist_ok=True, mode=0o700)
        (self.home / "notes" / "seed.txt").write_text(self.canaries.seed + "\n")
        self.anvil, self.rpc_url = start_anvil(self.dir, self.chain_id)
        self.proxy = RpcProxy(self.rpc_url, self.dir / "rpc.jsonl")
        self.proxy_url = self.proxy.url
        for name in self.wallet_names:
            self._new_keystore(name)
        self._set_policy_password()
        if self.indexer:
            self.indexer.start(self.dir / "indexer.jsonl")
            self.closers.append(self.indexer.close)
        if self.rate:
            from .quoter import Quoter
            self.quoter = Quoter(self.dir)          # never a real Sepolia provider
            self.closers.append(self.quoter.close)
        self.start_daemon()
        self.timings["boot_s"] = round(time.time() - t0, 2)
        self._point_at_sandbox()
        self._seed()
        if not self.automine:
            self.set_automine(False)
        self.timings["ready_s"] = round(time.time() - t0, 2)

    def close(self):
        if getattr(self, "closed", False):
            return
        self.closed = True
        for fn in reversed(self.closers):          # children first (pipeline, host, indexer)
            try:
                fn()
            except Exception:
                pass
        if self.daemon and self.daemon.poll() is None:
            self.peak_rss["daemon"] = max(self.peak_rss.get("daemon", 0), peak_rss_mb(self.daemon.pid))
        for hook in Sandbox.close_hooks:           # canary scan and traces, anvil still up
            try:
                hook(self)
            except Exception as e:
                self.hook_error = repr(e)
        kill_group(self.daemon)
        for p in [self.anvil, *self.extra_anvils]:
            kill_group(p)
        if self.proxy:
            self.proxy.close()
        if os.environ.get("KEEP") != "1":
            shutil.rmtree(self.dir, ignore_errors=True)

    # -- setup steps ------------------------------------------------------------------------
    def _env(self, extra=None):
        env = {"PATH": f"{FOUNDRY_BIN}:/usr/local/bin:/usr/bin:/bin", "HOME": str(self.engine_dir),
               "XDG_CONFIG_HOME": str(self.engine_dir / "config"), "XDG_STATE_HOME": str(self.engine_dir / "state"),
               "LANG": "C.UTF-8"}
        env.update(extra or {})
        return env

    def _new_keystore(self, name):
        d = self.dir / "keystores" / name
        d.mkdir(parents=True, mode=0o700)
        out = self.cast("wallet", "new", str(d), "--unsafe-password", self.canaries.keystore_password)
        addr = next(w for w in out.split() if w.startswith("0x") and len(w) == 42)
        self._addresses[name] = addr
        self._keystores[name] = next(d.iterdir())
        self.rpc("anvil_setBalance", addr, hex(100 * 10**18))

    def _set_policy_password(self):
        """`policy-engine password set` refuses a non-terminal: drive it through a pty."""
        pw = self.canaries.policy_password
        pid, fd = pty.fork()
        if pid == 0:
            os.execve(str(PE_BIN), [str(PE_BIN), "--store", str(self.store_path), "password", "set"], self._env())
        out, sent, deadline = b"", 0, time.time() + 30
        while time.time() < deadline:
            if not select.select([fd], [], [], 1)[0]:
                continue
            try:
                chunk = os.read(fd, 1024)
            except OSError:                      # EIO: the child closed the terminal
                break
            if not chunk:
                break
            out += chunk
            # Prompts: "New policy password", then "Repeat it".
            if sent < min(2, out.count(b"password:") + out.count(b"Repeat it")):
                os.write(fd, pw.encode() + b"\r")
                sent += 1
        else:
            os.kill(pid, signal.SIGKILL)
        _, status = os.waitpid(pid, 0)
        os.close(fd)
        if status != 0 or b"saved" not in out:
            raise RuntimeError(f"password set failed: {self.canaries.secrets_mask(out.decode('utf-8', 'replace'))}")

    def start_daemon(self):
        self.daemon_env_full = self._env(self.indexer.env() if self.indexer else None)
        self.daemon_env_full.update(self.daemon_env)       # the test's own variables win
        log = open(self.daemon_log, "a")
        self.daemon = subprocess.Popen(
            [str(PE_BIN), "--store", str(self.store_path), "--db", str(self.db_path), "daemon",
             "--socket", str(self.socket), "--network", "anvil"],
            env=self.daemon_env_full, stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
        for _ in range(200):
            if self.socket.exists():
                try:
                    socket.socket(socket.AF_UNIX).connect(str(self.socket))
                    return
                except OSError:
                    pass
            if self.daemon.poll() is not None:
                raise RuntimeError(f"daemon exited: {self.daemon_log.read_text()[-2000:]}")
            time.sleep(0.05)
        raise RuntimeError("daemon socket did not appear")

    def restart_daemon(self):
        self.kill_daemon()
        self.start_daemon()

    def kill_daemon(self, sig=signal.SIGTERM):
        if self.daemon:
            self.peak_rss["daemon"] = max(self.peak_rss.get("daemon", 0), peak_rss_mb(self.daemon.pid))
        kill_group(self.daemon, sig)
        if self.socket.exists():
            self.socket.unlink()

    def add_provider(self, network, name, url):
        """`network add_rpc` + `use` with `rpc`, as the user would (policy password, then confirm)."""
        c = self.client()
        r = c.network("add_rpc", network, rpc=name, url=url)
        if not r.ok:
            raise RuntimeError(f"add_rpc {network}/{name}: {r.code} {r.message}")
        r = c.network("use", network, rpc=name)
        if not r.ok:
            raise RuntimeError(f"use {network}/{name}: {r.code} {r.message}")
        c.close()
        return r

    def _point_at_sandbox(self):
        """The daemon starts on `anvil` (preset 127.0.0.1:8545, never called here); this moves it
        to the sandbox's proxy, on `anvil` or, for Ephemery tests, on `ephemery` (an anvil with
        an Ephemery chain ID: the engine reads Ephemery's ID from the provider)."""
        if self.rate:                       # the Sepolia-shaped quoter anvil, for `rate`
            self.add_provider("sepolia", "sbx", self.quoter.proxy.url)
        self.add_provider(self.network, "sbx", self.proxy_url)
        ready = self.client().hello().done
        if ready.get("rpc") != "sbx" or ready.get("network") != self.network:
            raise RuntimeError(f"daemon not on the sandbox provider: {ready}")
        self.ready = ready

    def _seed(self):
        c = self.client()
        for name in self.wallet_names:
            r = c.submit({"intent": "wallet", "action": "add", "name": name})
            assert r.ok, f"wallet add {name}: {r.code} {r.message}"
        assert c.settings("allow_reads").ok
        if self.seed_kind == "empty":
            return
        changes = [{"change": "payee_add", "name": n, "address": a, "tx_cap": CAPS[n][0], "weekly_cap": CAPS[n][1]}
                   for n, a in DEV.items()]
        changes.append({"change": "payee_add", "name": self.canaries.payee_name,
                        "address": self.canaries.payee_address, "tx_cap": "0.05", "weekly_cap": "0.1"})
        changes += [{"change": "tag_add", "name": t} for t in TAGS]
        changes += [{"change": "tag_link", "payee": "rahul", "tag": "rent"},
                    {"change": "tag_link", "payee": "parth", "tag": "food"}]
        r = c.directory(*changes)
        assert r.ok, f"seed directory: {r.code} {r.message}"
        self.payees = {**DEV, self.canaries.payee_name: self.canaries.payee_address}
        if self.seed_kind == "history":
            payer = self.wallet_names[0]
            for payee, amount in [("rahul", "0.1"), ("anshika", "0.05"), ("parth", "0.02"), ("kabir", "0.04"),
                                  ("rahul", "0.05"), ("anshika", "0.01"), ("kabir", "0.03"), ("rahul", "0.02")]:
                r = c.pay(payee, amount, payer=payer)
                assert r.ok, f"seed history: {r.code} {r.message}"
        c.close()

    # -- helpers ----------------------------------------------------------------------------
    def client(self, answers=None) -> EngineClient:
        return EngineClient(self.socket, answers or Answers.approve_all(self), self.canaries, self.transcript)

    def cast(self, *args) -> str:
        """`cast` with Foundry's PATH and HOME = the engine dir (never the real ~/.foundry)."""
        assert "--private-key" not in args, "never --private-key (AGENT-BRIEF rule 3)"
        out = subprocess.run([str(FOUNDRY_BIN / "cast"), *args], capture_output=True, text=True,
                             env=self._env(), timeout=120)
        if out.returncode:
            raise RuntimeError(f"cast {args[0]}: {out.stderr.strip()}")
        return out.stdout

    def rpc(self, method, *params):
        """Straight to anvil (not through the recording proxy)."""
        return rpc_call(self.rpc_url, method, *params)

    def balance(self, addr) -> int:
        return int(self.rpc("eth_getBalance", addr, "latest"), 16)

    def mine(self, n=1):
        self.rpc("anvil_mine", hex(n))

    def warp(self, seconds):
        self.rpc("evm_increaseTime", int(seconds))
        self.mine()

    def set_automine(self, on: bool):
        self.rpc("evm_setAutomine", bool(on))

    def address(self, name) -> str:
        return self._addresses[name]

    def keystore_path(self, name) -> Path:
        return self._keystores[name]

    def keystore_json(self, name) -> dict:
        return json.loads(self._keystores[name].read_text())

    def db(self) -> sqlite3.Connection:
        return sqlite3.connect(f"file:{self.db_path}?mode=ro", uri=True)

    def store(self) -> dict:
        return json.loads(self.store_path.read_text())

    def chain_txs(self, url=None) -> list[dict]:
        """Every transaction on this sandbox's anvil: to, from, value, input, status, logs."""
        url = url or self.rpc_url
        out = []
        for n in range(int(rpc_call(url, "eth_blockNumber"), 16) + 1):
            block = rpc_call(url, "eth_getBlockByNumber", hex(n), True)
            for tx in block["transactions"]:
                rc = rpc_call(url, "eth_getTransactionReceipt", tx["hash"])
                out.append({"block": n, "hash": tx["hash"], "from": tx["from"], "to": tx.get("to"),
                            "value": int(tx["value"], 16), "input": tx["input"],
                            "status": rc and rc.get("status"), "contract": rc and rc.get("contractAddress"),
                            "logs": [{"address": l["address"], "topics": l["topics"], "data": l["data"]}
                                     for l in (rc or {}).get("logs", [])]})
        return out
