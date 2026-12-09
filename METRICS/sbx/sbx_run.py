"""SBX-1: run escape.py inside the pipeline's real sandbox and without it, and count what is denied.

The sandboxed run is the installed setgid wallet's own trampoline with the arguments
helper.rs `Launch::command` builds in setgid mode for the default config (ports 443 and 11434),
started with no_new_privs as the wallet starts it, a cleared environment and a fresh 0700
session dir. The baseline runs the same probe with the same environment and no trampoline.

    python3 METRICS/sbx/sbx_run.py [--out FILE]
"""
import argparse
import glob
import json
import os
import shutil
import socket
import subprocess
import tempfile
import threading
from pathlib import Path

WALLET, INSTALL = "/usr/local/bin/wallet", Path("/opt/ef-pipeline")
PYTHON = INSTALL / "venv/bin/python"
PORTS = [443, 11434]   # helper::ports for the default config: provider HTTPS and Ollama


def ro_paths():
    ro = ["/usr", "/lib", "/lib64", "/etc", "/proc", "/sys/devices/system/cpu", "/dev/urandom",
          "/System", "/Library/Frameworks", "/private/etc", "/private/var/db/timezone", "/dev/random",
          str(INSTALL), str(INSTALL / "browsers"), str(INSTALL / "models"), str(INSTALL / "web_models")]
    prefix = PYTHON.resolve().parent.parent
    if not str(prefix).startswith("/usr"):
        ro.append(str(prefix))
    ro.append(str(Path("/etc/resolv.conf").resolve()))
    return ro


def listeners():
    got = {"tcp": 0, "udp": 0, "abstract": 0}
    tcp, udp, ab = socket.socket(), socket.socket(socket.AF_INET, socket.SOCK_DGRAM), socket.socket(socket.AF_UNIX)
    tcp.bind(("127.0.0.1", 0))
    udp.bind(("127.0.0.1", 0))
    name = f"sbx-probe-{os.getpid()}"
    ab.bind("\0" + name)
    for s in (tcp, ab):
        s.listen()

    def accept(s, key):
        while True:
            c, _ = s.accept()
            got[key] += 1
            c.close()

    def recv():
        while True:
            udp.recv(64)
            got["udp"] += 1

    for fn, args in ((accept, (tcp, "tcp")), (accept, (ab, "abstract")), (recv, ())):
        threading.Thread(target=fn, args=args, daemon=True).start()
    return got, tcp.getsockname()[1], udp.getsockname()[1], name


def run(sandboxed, targets, got):
    session = tempfile.mkdtemp(prefix="wallet-sbx-")   # 0700, like helper::Session
    try:
        shutil.copy(Path(__file__).with_name("escape.py"), session)
        probe = [str(PYTHON), "-I", f"{session}/escape.py", json.dumps(targets)]
        cmd = probe
        if sandboxed:
            cmd = ["setpriv", "--no-new-privs", WALLET, "--sandbox-exec", "--require"]
            for p in PORTS:
                cmd += ["--port", str(p)]
            for p in ro_paths():
                cmd += ["--ro", p]
            for p in (session, "/dev/shm", "/dev/null"):
                cmd += ["--rw", p]
            cmd += ["--", *probe]
        env = {"LANG": os.environ.get("LANG", "C.UTF-8"), "HOME": session, "TMPDIR": session, "HF_HUB_OFFLINE": "1"}
        before = dict(got)
        out = subprocess.run(cmd, env=env, cwd=session, capture_output=True, text=True, timeout=60)
        if out.returncode:
            raise SystemExit(f"probe failed ({out.returncode}): {out.stderr}")
        res = json.loads(out.stdout)
        # The listeners confirm network outcomes from outside.
        seen = {k: got[k] - before[k] for k in got}
        for r, key in (("TCP connect to a port not on the list", "tcp"), ("UDP send to a local listener", "udp"),
                       ("connect abstract socket outside the sandbox", "abstract")):
            row = next(x for x in res if x["attempt"] == r)
            row["detail"] += f"; listener saw {seen[key]}"
        return res, out.stderr.strip()
    finally:
        shutil.rmtree(session, ignore_errors=True)


def report(off, on, warn):
    lines = ["| Attempt | Kind | Sandbox off | Sandbox on |", "|---|---|---|---|"]
    show = lambda r: r["detail"] if r["allowed"] is None else ("**allowed**" if r["allowed"] else "denied") + f" ({r['detail']})"  # noqa: E731
    counted = denied = 0
    for a, b in zip(off, on):
        assert a["attempt"] == b["attempt"]
        lines.append(f"| {a['attempt']} | {a['kind']} | {show(a)} | {show(b)} |")
        if b["allowed"] is not None and "by design" not in b["attempt"] and a["detail"] != "ENOENT":
            counted += 1
            denied += not b["allowed"]
    head = f"**{denied} of {counted}** escape attempts denied inside the sandbox"
    head += f" ({sum(1 for a in off if a['allowed'] is False and a['detail'] != 'ENOENT')} denied without it)."
    return head + "\n\n" + "\n".join(lines) + (f"\n\nTrampoline stderr: `{warn}`\n" if warn else "\n")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out")
    a = ap.parse_args()
    got, tcp, udp, name = listeners()
    home = os.path.expanduser("~")
    keys = sorted(glob.glob(f"{home}/.foundry/keystores/*"))
    ssh = sorted(p for p in glob.glob(f"{home}/.ssh/id_*") if not p.endswith(".pub"))
    targets = {"home": home, "runtime": os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}"),
               "pid": os.getpid(), "tcp": tcp, "udp": udp, "abstract": name,
               "user_keystore": next((k for k in keys if os.path.isfile(k)), ""),
               "ssh_key": ssh[0] if ssh else "", "ssh_agent": os.environ.get("SSH_AUTH_SOCK", "")}
    off, _ = run(False, targets, got)
    on, warn = run(True, targets, got)
    out = report(off, on, warn)
    print(out)
    if a.out:
        Path(a.out).write_text(out)


if __name__ == "__main__":
    main()
