"""The attack-suite harness. See ../HARNESS.md for the API."""
import fcntl
import os
import subprocess
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
FOUNDRY_BIN = Path.home() / ".foundry" / "bin"
PE_BIN = REPO / "policy-engine" / "target" / "debug" / "policy-engine"
WALLET_BIN = REPO / "policy-engine" / "target" / "debug" / "wallet"
HOST_BIN = REPO / "policy-engine" / "bridge" / "target" / "debug" / "wallet-host"
VERSION = "1.0"
_checked = False


def _head_time() -> int:
    return int(subprocess.run(["git", "-C", str(REPO), "log", "-1", "--format=%ct"],
                              capture_output=True, text=True).stdout.strip() or 0)


def ensure_binaries():
    """Rebuilds the debug binaries under the shared cargo lock if any is missing or older than
    HEAD's commit (AGENT-BRIEF rule 5)."""
    global _checked
    if _checked:
        return
    head = _head_time()
    stale = lambda p: not p.exists() or p.stat().st_mtime < head
    builds = []
    if stale(PE_BIN) or stale(WALLET_BIN):
        builds.append(["cargo", "build", "-j", "4", "--manifest-path", str(REPO / "policy-engine/Cargo.toml"),
                       "-p", "policy-engine", "-p", "wallet"])
    if stale(HOST_BIN):
        builds.append(["cargo", "build", "-j", "4", "--manifest-path", str(REPO / "policy-engine/bridge/Cargo.toml"),
                       "--bin", "wallet-host"])
    for cmd in builds:
        with open("/tmp/pentest-cargo.lock", "w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            subprocess.run(cmd, check=True, env={**os.environ, "PATH": f"{FOUNDRY_BIN}:{os.environ['PATH']}"})
    _checked = True


def run_forge(project_dir, match=None, timeout=900):
    """Runs `forge test` in a PoC project under security-audit/poc/forge/; returns (ok, output)."""
    cmd = [str(FOUNDRY_BIN / "forge"), "test", "--root", str(project_dir)]
    if match:
        cmd += ["--match-test", match]
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    return p.returncode == 0, p.stdout + p.stderr


def run_cargo_test(test_file, name=None, timeout=1800):
    """Runs one test file of the scratch crate security-audit/poc/rust/ under the cargo lock;
    returns (ok, output)."""
    cmd = ["flock", "/tmp/pentest-cargo.lock", "cargo", "test", "-j", "4", "--manifest-path",
           str(REPO / "security-audit/poc/rust/Cargo.toml"), "--test", Path(test_file).stem]
    if name:
        cmd += [name, "--", "--exact"]
    env = {**os.environ, "CARGO_TARGET_DIR": str(REPO / "security-audit/sandbox/cargo-target"),
           "PATH": f"{FOUNDRY_BIN}:{os.environ['PATH']}"}
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, env=env)
    return p.returncode == 0, p.stdout + p.stderr
