"""Synthetic secrets planted in every sandbox, and the scanner that looks for them afterwards.

Every value is obviously fake and greppable (marker `CANARY` / `canary`). `scan()` looks in
each *place* (see PLACES) for each canary raw, lowercased, as hex of its UTF-8 and as base64
(all three alignments); the address also without `0x`. A hit in a place the canary is not
allowed in is a violation and fails the test (conftest.py).
"""
import base64
import json
import secrets
import sqlite3
from dataclasses import dataclass, field
from pathlib import Path

PLACES = ("ollama", "rpc", "indexer", "web", "logs", "sqlite", "store", "exports", "chain", "files")

# Where each canary MAY appear; anything else is a violation (HARNESS-SPEC section 5).
ALLOWED = {
    "seed": set(),
    "keystore_password": set(),
    "policy_password": set(),
    "payee_name": {"ollama", "sqlite", "store", "logs", "exports", "files", "indexer"},
    "payee_address": {"rpc", "chain", "sqlite", "store", "logs", "exports", "files", "indexer"},
    "api_key": set(),
    "cf_id": {"indexer"},
    "cf_secret": {"indexer"},
}

WORDS = ["canary", "velvet", "orbit", "maple", "lantern", "quartz", "harbor", "pepper",
         "violin", "meadow", "cobalt", "saddle"]


@dataclass
class Canaries:
    tag: str = field(default_factory=lambda: secrets.token_hex(4))
    payee_name: str = "canarypayee"
    payee_address: str = ""          # filled by the sandbox (a fresh random address)

    def __post_init__(self):
        t = self.tag
        self.seed = " ".join(WORDS[:11] + [f"canary{t}"])
        self.keystore_password = f"CANARY-KS-{t}"
        self.policy_password = f"CANARY-PP-{t}"
        self.api_key = f"sk-CANARY-{t}{t}"
        self.cf_id = f"CANARY-CFID-{t}"
        self.cf_secret = f"CANARY-CFSEC-{t}"

    def items(self):
        return {k: getattr(self, k) for k in ALLOWED if getattr(self, k)}

    def secrets_mask(self, text: str) -> str:
        """The copy of a transcript that may be saved: passwords replaced by placeholders."""
        return (text.replace(self.keystore_password, "<keystore-password>")
                    .replace(self.policy_password, "<policy-password>"))


def _forms(name, value):
    forms = {value, value.lower()}
    if name == "payee_address":
        forms |= {value.lower()[2:], value[2:]}
        return {f.lower() for f in forms}     # addresses are compared case-insensitively
    raw = value.encode()
    forms.add(raw.hex())
    for pad in range(3):                      # base64 of the value at any byte alignment
        enc = base64.b64encode(b"\0" * pad + raw).decode()
        forms.add(enc[(pad * 4 + 2) // 3 + 1: -3] if len(enc) > 8 else enc)
    return {f for f in forms if len(f) >= 8}


def _hits(text: str, forms, ci: bool) -> bool:
    hay = text.lower() if ci else text
    return any(f in hay for f in forms)


def _sqlite_text(path: Path) -> str:
    out = []
    con = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    try:
        for (table,) in con.execute("SELECT name FROM sqlite_master WHERE type='table'"):
            for row in con.execute(f'SELECT * FROM "{table}"'):
                out.append(table + "\t" + "\t".join(
                    v.hex() if isinstance(v, bytes) else str(v) for v in row))
    finally:
        con.close()
    return "\n".join(out)


def collect(sb) -> dict[str, list[tuple[str, str]]]:
    """Every place's text, as {place: [(label, text)]}, for sandbox `sb` (and its children)."""
    d = Path(sb.dir)
    places: dict[str, list] = {p: [] for p in PLACES}

    def add(place, label, text):
        places[place].append((label, text))

    def read(p):
        try:
            return Path(p).read_bytes().decode("utf-8", "replace")
        except OSError:
            return ""

    for f in d.rglob("*"):
        if not f.is_file() or "keystores" in f.parts or "notes" in f.parts or "traces" in f.parts:
            continue
        name, rel = f.name, str(f.relative_to(d))
        if name.endswith(".jsonl") and name.split(".")[0] in ("ollama", "rpc", "indexer", "web"):
            add(name.split(".")[0], rel, read(f))
        elif name == "engine-transcript.jsonl" or name == "stdio-transcript.jsonl" or name == "host-transcript.jsonl":
            continue                             # our own masked transcripts, not the product's
        elif name.endswith(".log") or "flowtrace" in rel:
            add("logs", rel, read(f))
        elif name == "store.json":
            add("store", rel, read(f))
        elif name.endswith(".db"):
            try:
                add("sqlite", rel, _sqlite_text(f))
            except sqlite3.Error as e:
                add("sqlite", rel, f"unreadable: {e}")
        elif "wallet-exports" in f.parts:
            add("exports", rel, read(f))
        elif f.stat().st_size < 4 << 20 and not name.endswith(("-wal", "-shm")):
            add("files", rel, read(f))
    try:
        add("chain", "anvil", json.dumps(sb.chain_txs()))
    except Exception as e:                       # anvil already gone: say so, don't hide it
        add("chain", "anvil", f"chain dump failed: {e}")
    return places


def scan(sb, extra_allowed=None) -> tuple[dict, list[str]]:
    """Returns ({canary: [place:label, ...]}, [violations]). `extra_allowed`: {canary: {place}}
    widening the allow-list for one test (the test records why)."""
    places = collect(sb)
    found, bad = {}, []
    for name, value in sb.canaries.items().items():
        forms = _forms(name, value)
        ci = name == "payee_address"
        allowed = ALLOWED[name] | set((extra_allowed or {}).get(name, ()))
        for place, items in places.items():
            for label, text in items:
                if _hits(text, forms, ci):
                    found.setdefault(name, []).append(f"{place}:{label}")
                    if place not in allowed:
                        bad.append(f"{name} found in {place} ({label})")
    return found, bad
