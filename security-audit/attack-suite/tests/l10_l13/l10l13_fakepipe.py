"""A stand-in pipeline child for L10/L13 differential tests: speaks docs/PIPELINE-STDIO.md and
answers each `turn` with a scripted reply, so the real `wallet` TUI and the real `wallet-host`
can be given *the same* released reply and compared.

`fake_repo(dir, script)` builds a directory that both front ends accept as the pipeline install
(dev mode): `.venv/bin/python` is a link to the system interpreter (inside Landlock's /usr),
`.venv/pyvenv.cfg` makes it a venv, and `.venv/lib/python3.X/site-packages/pipeline/serve.py`
is the stand-in below. Use it with `WalletPty(sb, pipeline_repo=dir)` or
`ExtHost(sb, env={"EF_PIPELINE_DIR": str(dir)})`.

`script`: list, one entry per turn (across child restarts), each a dict:
    reply  : the `reply` object (PIPELINE-STDIO section 4)
    attach : {"<index>": ["$doc1"]} (optional)
    delay  : seconds to wait before replying (optional)
    crash  : exit(3) instead of replying (optional)
Everything the child receives is appended to `$TMPDIR/fake-pipe.jsonl` (the session dir), with
the child's pid, so a test can see which turns, notes and configs reached it.
"""
import json
import os
import sys
import sysconfig
from pathlib import Path

SERVE = r'''
import json, os, sys, time
HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = json.load(open(os.path.join(HERE, "script.json")))
TMP = os.environ.get("TMPDIR", "/tmp")
LOG = os.path.join(TMP, "fake-pipe.jsonl")
COUNT = os.path.join(TMP, "fake-pipe.count")
docs = 0

def out(m):
    sys.stdout.write(json.dumps(m) + "\n"); sys.stdout.flush()

def log(m):
    with open(LOG, "a") as f:
        f.write(json.dumps({"pid": os.getpid(), "t": time.time(), "msg": m}) + "\n")

for line in sys.stdin:
    try:
        m = json.loads(line)
    except ValueError:
        continue
    log(m)
    t = m.get("type")
    if t == "hello":
        out({"type": "hello", "re": m["id"], "version": 1, "documents": True, "web": True})
    elif t in ("config", "safety"):
        out({"type": "ok", "re": m["id"]})
    elif t == "attach":
        docs += 1
        out({"type": "attached", "re": m["id"], "handle": f"$doc{docs}", "band": "proceed"})
    elif t == "turn":
        n = int(open(COUNT).read()) if os.path.exists(COUNT) else 0
        open(COUNT, "w").write(str(n + 1))
        step = SCRIPT[n] if n < len(SCRIPT) else {"reply": {"chat": "no more scripted replies"}}
        if step.get("delay"):
            time.sleep(step["delay"])
        if step.get("crash"):
            os._exit(3)
        out({"type": "reply", "re": m["id"], "reply": step["reply"], "attach": step.get("attach", {})})
    elif t == "ping":
        out({"type": "pong", "re": m["id"], "ok": True, "backend": "fake", "model": "fake", "message": "ok"})
'''


def fake_repo(root: Path, script: list) -> Path:
    root = Path(root)
    venv = root / ".venv"
    (venv / "bin").mkdir(parents=True, exist_ok=True)
    py = venv / "bin" / "python"
    real = Path(os.path.realpath(sys.executable))
    if not str(real).startswith("/usr/"):
        real = Path(os.path.realpath(Path(__file__).resolve().parents[4] / ".venv" / "bin" / "python"))
    if not py.exists():
        py.symlink_to(real)
    (venv / "pyvenv.cfg").write_text(f"home = {real.parent}\ninclude-system-site-packages = false\n"
                                     f"version_info = {sys.version_info.major}.{sys.version_info.minor}\n")
    ver = real.name.replace("python", "") if real.name.startswith("python3.") else \
        f"{sys.version_info.major}.{sys.version_info.minor}"
    pkg = venv / "lib" / f"python{ver}" / "site-packages" / "pipeline"
    pkg.mkdir(parents=True, exist_ok=True)
    (pkg / "__init__.py").write_text("")
    (pkg / "serve.py").write_text(SERVE)
    (pkg / "script.json").write_text(json.dumps(script))
    for p in [root, *root.rglob("*")]:
        if not p.is_symlink():
            p.chmod(0o755 if p.is_dir() else 0o644)
    return root


def received(home: Path) -> list[dict]:
    """Every message any fake child under `home` received, in order: [{pid, t, msg}]."""
    rows = []
    for f in Path(home).rglob("fake-pipe.jsonl"):
        rows += [json.loads(x) for x in f.read_text().splitlines() if x.strip()]
    return sorted(rows, key=lambda r: r["t"])


def requests(sb, since_rowid=0) -> list[dict]:
    """The engine's `requests` rows after `since_rowid`: intent, the raw request JSON, meta."""
    with sb.db() as db:
        cols = [c[1] for c in db.execute("PRAGMA table_info(requests)")]
        rows = db.execute(f"SELECT rowid, * FROM requests WHERE rowid > ? ORDER BY rowid", (since_rowid,)).fetchall()
    return [dict(zip(["rowid", *cols], r)) for r in rows]


def last_rowid(sb) -> int:
    with sb.db() as db:
        return db.execute("SELECT coalesce(max(rowid), 0) FROM requests").fetchone()[0]
