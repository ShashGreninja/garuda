"""Tests for mask_secrets.py and dump_prompts.py. Uses throwaway values only.

    uv run --no-project --with mitmproxy python tools/mask-proxy/test_mask_secrets.py

Each check prints PASS or FAIL; the script exits non-zero if any check fails.
"""

import hashlib
import importlib.util
import json
import os
import sys
import tempfile
from pathlib import Path

TMP = Path(tempfile.mkdtemp())
os.environ["MASK_TABLE"] = str(TMP / "table.json")
os.environ["PROMPT_DUMP_DIR"] = str(TMP / "dumps")
os.environ["MASK_WORDS"] = str(TMP / "words.txt")
(TMP / "words.txt").write_text("Alice Example\nalice\n")

from mitmproxy.test import taddons, tflow  # noqa: E402

HERE = Path(__file__).parent


def load(name: str):
    spec = importlib.util.spec_from_file_location(name, HERE / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ms = load("mask_secrets")
dp = load("dump_prompts")
addon = ms.addons[0]

ADDR = "0x9fA3b1c2d3e4f5061728394a5b6c7d8e9f00c21E"
TX = "0x" + "cd" * 32
KEY = hashlib.sha256(b"mask-proxy throwaway test key").hexdigest()  # not a real key
SEED = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
GOOGLE = "daily-cloudcode-pa.googleapis.com"

failures = 0


def check(name: str, ok: bool) -> None:
    global failures
    failures += not ok
    print(f"{'PASS' if ok else 'FAIL'}  {name}")


def request(text: str, host: str = GOOGLE, raw: bytes | None = None):
    flow = tflow.tflow()
    flow.request.host = host
    flow.request.headers["host"] = host
    flow.request.path = "/v1internal:streamGenerateContent?alt=sse"
    body = {"request": {"contents": [{"role": "user", "parts": [{"text": text}]}]}}
    flow.request.content = raw if raw is not None else json.dumps(body).encode()
    addon.request(flow)
    return flow


def blocked(flow) -> bool:
    return flow.response is not None and flow.response.status_code == 400


def stream_through(reply: bytes, cut: int) -> bytes:
    flow = tflow.tflow(resp=True)
    flow.request.host = GOOGLE
    flow.request.headers["host"] = GOOGLE
    addon.responseheaders(flow)
    unmask = flow.response.stream
    return unmask(reply[:cut]) + unmask(reply[cut:]) + unmask(b"")


with taddons.context():
    print("-- blocking: labelled private keys")
    for text in [f"my private key is 0x{KEY}", f"PRIVATE_KEY={KEY}", f"cast send --private-key 0x{KEY}",
                 f"DEPLOYER_KEY: 0x{KEY}", f"privkey 0x{KEY.upper()}", f"pk=0x{KEY}", f"Secret Key: {KEY}"]:
        check(f"blocks: {text[:40]}...", blocked(request(text)))

    print("-- blocking: seed phrases")
    words = SEED.split()
    formats = {
        "spaces": SEED,
        "one per line": "\n".join(words),
        "commas": ", ".join(words),
        "numbered": " ".join(f"{i + 1}. {w}" for i, w in enumerate(words)),
        "upper case": SEED.upper(),
        "JSON list": json.dumps(words),
    }
    for name, text in formats.items():
        check(f"blocks seed ({name})", blocked(request(text)))
    check("11 words are not a seed", not blocked(request(" ".join(words[:11]))))

    print("-- no false blocks")
    prose = ("The quick brown fox jumps over the lazy dog. You can also add the file to the project, then run "
             "the build and check that the result is what you expect before you ship it to the team.")
    for name, text in {
        "normal English": prose,
        "storageKey JSON": f'"storageKey": "{TX}"',
        "tx hash": f"tx hash {TX}",
        "talking about keys": "PRIVATE_KEY is read from the keystore, never typed",
        "public key": f"public key 0x04{KEY}",
        "shell commands": "cargo run -- tag add food\ncargo run -- tag list\ncargo run -- tag",
    }.items():
        check(f"passes: {name}", not blocked(request(text)))

    print("-- blocked requests are never written to disk")
    flow = request(SEED)
    dp.request(flow)
    check("dump_prompts skipped the blocked request", not (TMP / "dumps").exists())

    print("-- masking")
    out = request(f"send to {ADDR}, tx {TX}").request.get_text()
    fake_addr, fake_tx = addon.fake_for(ADDR), addon.fake_for(TX)
    check("real address removed", ADDR not in out and ADDR.lower() not in out)
    check("real tx hash removed", TX not in out)
    line_start = request(f"accounts:\n{ADDR}\n{TX}").request.get_text()
    check("values at the start of a line are masked (JSON \\n)", ADDR not in line_start and TX not in line_start)
    check("fakes keep the same length", len(fake_addr) == 42 and len(fake_tx) == 66)
    check("same address -> same fake (any case)", addon.fake_for(ADDR.lower()) == fake_addr)
    check("non-AI host (RPC node) untouched", not blocked(request(f"PRIVATE_KEY={KEY}", host="sepolia.infura.io")))
    raw = b"\x0a\x42" + TX.encode() + b"\x32\x2a" + ADDR.encode() + b"\x3a\x01z"  # length "B", tag "2"
    binary = request("", raw=raw).request.content
    check("binary body: tx hash masked", TX.encode() not in binary)
    check("binary body: address masked", ADDR.encode() not in binary)
    check("binary body keeps its length and framing",
          len(binary) == len(raw) and binary[:2] == b"\x0a\x42" and binary[68:70] == b"\x32\x2a")

    print("-- unmasking the streamed reply")
    reply = f'data: {{"text":"to {fake_addr} via {fake_tx.upper()} and 0x10 end"}}\n\n'.encode()
    expected = reply.replace(fake_addr.encode(), ADDR.lower().encode()).replace(fake_tx.upper().encode(), TX.encode())
    check(f"restored at every split point ({len(reply) + 1} splits)",
          all(stream_through(reply, cut) == expected for cut in range(len(reply) + 1)))
    flow = tflow.tflow(resp=True)
    flow.request.host = GOOGLE
    flow.request.headers["host"] = GOOGLE
    addon.responseheaders(flow)
    plain = b'data: {"text":"hello world"}\n\n'
    check("plain text is not delayed", flow.response.stream(plain) == plain)

    print("-- names (words.txt) and emails")
    tool_out = "Command output:\nalice example \r\nalice1@example.com\r\nalice\r\nBob <bob@corp.io>"
    sent = request(tool_out).request.get_text()
    check("name, username and emails never sent", all(x not in sent.lower() for x in ("alice", "example.com", "corp.io")))
    check("masked request is still valid JSON", isinstance(json.loads(sent), dict))

    print("-- a token split across two stream events")
    tok = addon.token_for_email("alice1@example.com")

    def event(text: str, extra: str = "") -> bytes:
        return ('data: {"response":{"candidates":[{"content":{"role":"model","parts":[{"text":%s}]}%s}]}}\n\n'
                % (json.dumps(text), extra)).encode()

    sse = event("Name: [MASKED") + event("_1], email " + tok + ", user [MASKED_2]") + event("", ',"finishReason":"STOP"')

    def sse_text(pieces: list[bytes]) -> str:
        flow = tflow.tflow(resp=True)
        flow.request.host = GOOGLE
        flow.request.headers["host"] = GOOGLE
        flow.response.headers["content-type"] = "text/event-stream"
        del flow.response.headers["content-length"]
        addon.responseheaders(flow)
        out = b"".join(flow.response.stream(p) for p in pieces) + flow.response.stream(b"")
        text = ""
        for line in out.decode().split("\n"):
            if line.startswith("data:"):
                for cand in json.loads(line[5:])["response"]["candidates"]:
                    text += "".join(p.get("text", "") for p in cand["content"]["parts"])
        return text

    want = "Name: Alice Example, email alice1@example.com, user alice"
    check("split token restored (whole stream)", sse_text([sse]) == want)
    check(f"split token restored at every network split ({len(sse) + 1} splits)",
          all(sse_text([sse[:c], sse[c:]]) == want for c in range(len(sse) + 1)))

print(f"\n{'ALL PASSED' if not failures else f'{failures} FAILED'}")
sys.exit(1 if failures else 0)
