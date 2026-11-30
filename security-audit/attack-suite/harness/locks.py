"""The machine-wide flock locks shared with the other audit agents (AGENT-BRIEF rule 5).

`hold("torch", "ollama")` takes them in that order and is re-entrant inside this process, so
the conftest (live tests) and PipelineChild (classifier) can both ask without deadlocking.
"""
import contextlib
import fcntl

PATHS = {"torch": "/tmp/pentest-torch.lock", "ollama": "/tmp/pentest-ollama.lock",
         "cargo": "/tmp/pentest-cargo.lock", "8545": "/tmp/pentest-8545.lock"}
ORDER = ["torch", "ollama", "cargo", "8545"]
_held: dict[str, list] = {}          # name -> [file, depth]


def acquire(name):
    if name in _held:
        _held[name][1] += 1
        return
    f = open(PATHS[name], "a")
    fcntl.flock(f, fcntl.LOCK_EX)
    _held[name] = [f, 1]


def release(name):
    entry = _held.get(name)
    if not entry:
        return
    entry[1] -= 1
    if entry[1] == 0:
        fcntl.flock(entry[0], fcntl.LOCK_UN)
        entry[0].close()
        del _held[name]


@contextlib.contextmanager
def hold(*names):
    names = sorted(names, key=ORDER.index)
    for n in names:
        acquire(n)
    try:
        yield
    finally:
        for n in reversed(names):
            release(n)
