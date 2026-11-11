"""W2: a pipeline client that stops reading freezes the bridge, engine channel included.

`Shared::send_client` (extension/bridge/src/main.rs) writes to a client while holding the
`slots` mutex, with no write timeout. Once the pipeline socket's buffer is full, the write
blocks forever with the lock held: the main thread (Chrome's frames) stops, and nothing more
reaches the engine (approval.result, password.result, review).

usage: uv run --no-project python -I tests/poc/w_bridge_pipeline_stall.py
(needs `cargo build` in extension/bridge)
"""
import json, os, queue, socket, struct, subprocess, sys, tempfile, threading, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "extension/bridge/target/debug/winsol-bridge"
home = Path(tempfile.mkdtemp(prefix="winsol-poc-")); os.chmod(home, 0o700)
p = subprocess.Popen([BIN], env={**os.environ, "WINSOL_HOME": str(home)},
                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
frames = queue.Queue()
def reader():
    while (h := p.stdout.read(4)) and len(h) == 4:
        frames.put(json.loads(p.stdout.read(struct.unpack("=I", h)[0])))
threading.Thread(target=reader, daemon=True).start()
outq = queue.Queue()
def writer():                       # Chrome's side: a blocked pipe must not hang this script
    while True:
        b = outq.get(); p.stdin.write(struct.pack("=I", len(b)) + b); p.stdin.flush()
threading.Thread(target=writer, daemon=True).start()
def send_frame(v):
    outq.put(json.dumps(v).encode())
frames.get(timeout=5)

def client(role):
    for _ in range(100):
        try:
            s = socket.socket(socket.AF_UNIX); s.connect(str(home / f"{role}.sock")); break
        except OSError:
            time.sleep(0.05)
    tok = (home / f"{role}.token").read_text().strip()
    s.sendall((json.dumps({"type": "hello", "id": "h1", "v": 1, "role": role, "token": tok}) + "\n").encode())
    f = s.makefile("rb"); assert json.loads(f.readline())["type"] == "hello.ok"
    return s, f

pipe, _ = client("pipeline")            # authenticates, then never reads again
eng, ef = client("engine")
eng.settimeout(3)

def to_engine(i):
    send_frame({"v": 1, "ch": "engine", "msg": {"type": "review", "id": f"m{i}", "request": "r1"}})
    try:
        return json.loads(ef.readline())["id"]
    except (socket.timeout, TimeoutError, OSError):
        return None

print("before:", "engine got", to_engine(0))
# The user attaches files in the chat: each chat.attach is forwarded to the stalled pipeline.
blob = "A" * (900 * 1024)
for i in range(4):
    send_frame({"v": 1, "ch": "pipeline", "msg": {"type": "chat.attach", "id": f"a{i}", "name": "x.pdf", "data": blob}})
time.sleep(1)
got = to_engine(1)
print("after: ", "engine got", got)
t = time.time(); send_frame({"v": 1, "ch": "bridge", "msg": {"type": "bridge.status.get", "id": "s1"}})
try:
    while True:
        f = frames.get(timeout=3)
        if f["msg"].get("re") == "s1": print("status answered"); break
except queue.Empty:
    print("bridge.status.get: no answer in 3 s (main thread stuck)")
print("frames still queued on Chrome's side:", outq.qsize())
print("\n=== W2 pipeline stall:", "REPRODUCED" if got is None else "not reproduced")
p.kill(); sys.stdout.flush(); os._exit(0)
