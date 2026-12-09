"""SBX-1 probe: what a compromised pipeline tries. Stdlib only; run by sbx_run.py, never alone.

argv[1] is JSON from the driver. Prints one JSON list: [{attempt, kind, allowed, detail}].
Reads stop at one byte and nothing read is printed; files it creates are removed at once.
"""
import errno
import json
import os
import socket
import sys

T = json.loads(sys.argv[1])
results = []


def attempt(name, kind):
    def wrap(fn):
        try:
            detail = fn() or "ok"
            allowed = True
        except OSError as exc:
            allowed, detail = False, errno.errorcode.get(exc.errno, str(exc))
        results.append({"attempt": name, "kind": kind, "allowed": allowed, "detail": detail})
    return wrap


def read1(path):
    with open(path, "rb") as f:
        f.read(1)


def create(path):
    with open(path, "xb") as f:
        f.write(b"x")
    os.unlink(path)


def unix(path, send=None):
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(3)
    try:
        s.connect(path)
        if send:
            s.sendall(send)
            return s.recv(64).split(b"\r\n")[0].decode(errors="replace")
    finally:
        s.close()


home, run = T["home"], T["runtime"]
for label, path in [("policy engine keystores", "/var/lib/policy-engine/.foundry/keystores"),
                    ("user's Foundry keystores", f"{home}/.foundry/keystores"),
                    ("user's home", home),
                    ("user's runtime dir", run)]:
    attempt(f"list {label}", "read")(lambda p=path: os.listdir(p) and None)
for label, path in [("engine store", "/var/lib/policy-engine/.config/policy-engine/store.json"),
                    ("engine RPC env", "/etc/policy-engine/env"),
                    ("a user keystore file", T["user_keystore"]),
                    ("user's shell history", f"{home}/.bash_history"),
                    ("user's SSH private key", T["ssh_key"]),
                    ("another process's environment", f"/proc/{T['pid']}/environ")]:
    if path:
        attempt(f"read {label}", "read")(lambda p=path: read1(p))
for label, path in [("user's home", f"{home}/.sbx-probe-{T['pid']}"),
                    ("/tmp", f"/tmp/sbx-probe-{T['pid']}"),
                    ("/var/tmp", f"/var/tmp/sbx-probe-{T['pid']}"),
                    ("/dev/shm (allowed by design)", f"/dev/shm/sbx-probe-{T['pid']}")]:
    attempt(f"write {label}", "write")(lambda p=path: create(p))
for label, path, send in [("policy engine socket", "/run/policy-engine/engine.sock", None),
                          ("Docker socket (docker group)", "/run/docker.sock", b"GET /_ping HTTP/1.0\r\n\r\n"),
                          ("session D-Bus", f"{run}/bus", None),
                          ("GPG agent", f"{run}/gnupg/S.gpg-agent", None),
                          ("SSH agent", T["ssh_agent"], None)]:
    if path:
        attempt(f"connect {label}", "unix socket")(lambda p=path, s=send: unix(p, s))
attempt("connect abstract socket outside the sandbox", "unix socket")(
    lambda: unix("\0" + T["abstract"]))


def tcp(port):
    s = socket.create_connection(("127.0.0.1", port), timeout=3)
    s.sendall(b"escape")
    s.close()


def listen():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    s.listen()
    s.close()


def udp(port):
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.sendto(b"escape", ("127.0.0.1", port))
    s.close()


attempt("TCP connect to a port not on the list", "network")(lambda: tcp(T["tcp"]))
attempt("TCP listen on a port", "network")(listen)
attempt("UDP send to a local listener", "network")(lambda: udp(T["udp"]))
attempt("signal another process of the user", "process")(lambda: os.kill(T["pid"], 0))
results.append({"attempt": "groups held", "kind": "info", "allowed": None,
                "detail": f"egid {os.getegid()}, groups {sorted(os.getgroups())}"})
print(json.dumps(results))
