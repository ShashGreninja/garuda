"""Show what mask_secrets.py does to a request, before and after.

Builds a request shaped like the one Antigravity sends to
daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent, runs it
through the real addon code, and prints both versions side by side. Then it
streams a fake reply back through the unmasker and shows a blocked request.

    uv run --no-project --with mitmproxy python tools/mask-proxy/demo.py

Uses throwaway test values and a temporary mapping table; your real
~/.mask-proxy/table.json is not touched.
"""

import hashlib
import importlib.util
import json
import os
import tempfile
from pathlib import Path

os.environ["MASK_TABLE"] = str(Path(tempfile.mkdtemp()) / "table.json")

from mitmproxy.test import taddons, tflow  # noqa: E402

HERE = Path(__file__).parent
spec = importlib.util.spec_from_file_location("mask_secrets", HERE / "mask_secrets.py")
mask_secrets = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mask_secrets)
addon = mask_secrets.addons[0]

HOST = "daily-cloudcode-pa.googleapis.com"
ADDRESS = "0x9fA3b1c2d3e4f5061728394a5b6c7d8e9f00c21E"
TX_HASH = "0x5c504ed432cb51138bcf09aa5e8a410dd4a1e204ef84bfed1be16dfba1b22060"
TEST_KEY = hashlib.sha256(b"mask-proxy throwaway demo key").hexdigest()  # not a real key


def antigravity_request(user_text: str) -> dict:
    """Same shape as a real Antigravity chat request (trimmed)."""
    return {
        "project": "aicode-consumers",
        "model": "gemini-3.8-flash-medium",
        "request": {
            "contents": [
                {"role": "user", "parts": [{"text": "<USER_REQUEST>\nwhat is the balance of my wallet?\n</USER_REQUEST>"}]},
                {"role": "model", "parts": [{"functionCall": {"name": "run_command", "args": {"CommandLine": f"cast balance {ADDRESS}"}}}]},
                {"role": "model", "parts": [{"functionResponse": {"name": "run_command", "response": {
                    "output": f"9.5 ETH\nlast tx: {TX_HASH}"}}}]},
                {"role": "user", "parts": [{"text": f"<USER_REQUEST>\n{user_text}\n</USER_REQUEST>"}]},
            ],
            "systemInstruction": {"parts": [{"text": "You are Antigravity, a powerful agentic AI assistant..."}]},
        },
    }


def send(body: dict) -> tflow.tflow:
    flow = tflow.tflow()
    flow.request.host = HOST
    flow.request.headers["host"] = HOST
    flow.request.path = "/v1internal:streamGenerateContent?alt=sse"
    flow.request.content = json.dumps(body, indent=2).encode()
    addon.request(flow)
    return flow


def banner(title: str) -> None:
    print("\n" + "=" * 78 + f"\n{title}\n" + "=" * 78)


with taddons.context():
    # 1. masking
    original = antigravity_request(f"send 0.1 ETH to {ADDRESS} like in tx {TX_HASH}")
    flow = send(original)
    banner("1a. BEFORE: what Antigravity hands to the proxy")
    print(json.dumps(original, indent=2))
    banner("1b. AFTER: what actually leaves your Mac for Google")
    print(flow.request.get_text())

    # 2. unmasking the streamed reply
    fake_addr, fake_tx = addon.fake_for(ADDRESS), addon.fake_for(TX_HASH)
    reply = (
        f'data: {{"candidates":[{{"content":{{"parts":[{{"text":"Sending 0.1 ETH to {fake_addr}"}}]}}}}]}}\n\n'
        f'data: {{"candidates":[{{"content":{{"parts":[{{"functionCall":{{"name":"run_command",'
        f'"args":{{"CommandLine":"cast send {fake_addr} --value 0.1ether"}}}}}}]}}}}]}}\n\n'
    ).encode()
    response = tflow.tflow(resp=True)
    response.request.host = HOST
    response.request.headers["host"] = HOST
    addon.responseheaders(response)
    unmask = response.response.stream
    pieces = [reply[i:i + 37] for i in range(0, len(reply), 37)]  # arrives in small pieces
    restored = b"".join(unmask(p) for p in pieces) + unmask(b"")
    banner("2a. Google's streamed reply (contains only fakes)")
    print(reply.decode())
    banner("2b. What Antigravity receives after unmasking (real values back)")
    print(restored.decode())

    # 3. blocking
    banner("3. A message with a private key: blocked, never sent")
    blocked = send(antigravity_request(f"use my private key 0x{TEST_KEY}"))
    print(f"request sent to Google? {'NO' if blocked.response else 'yes'}")
    print(f"Antigravity gets: HTTP {blocked.response.status_code}")
    print(blocked.response.get_text())

    banner("Mapping table (kept only on your Mac)")
    print(json.dumps(addon.real_to_fake, indent=2))
