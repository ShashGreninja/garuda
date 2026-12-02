"""Mock Chainlink ETH/USD feed RPC for the zkAPI anvil test.

ANVIL TEST ONLY. Python standard library only; run with `python3 -I`.

A JSON-RPC endpoint on 127.0.0.1 for zkapi serverd's --native-billing-rpc-url.
eth_call to the feed address answers decimals(), latestRoundData() and
getRoundData(uint80); every other request (eth_chainId, vault reads, ...) is
passed to anvil unchanged.

Rounds are stable: round k (k >= 1) has updatedAt = BASE + (k-1)*ROUND_SECONDS,
where BASE is one second before this process started. serverd re-reads the
quoted round with getRoundData and requires the same data, so a round never
changes once published; a new round starts every ROUND_SECONDS. ROUND_SECONDS
must stay below the deployment's native_price_max_age_seconds.
"""

from __future__ import annotations

import json
import os
import sys
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HOST = "127.0.0.1"
PORT = int(os.environ.get("FEED_PORT", "43181"))
ANVIL_RPC = os.environ.get("ANVIL_RPC", "http://127.0.0.1:8545")
FEED = os.environ.get("FEED_ADDRESS", "0x0000000000000000000000000000000000001234").lower()
DECIMALS = 8
ETH_USD = os.environ.get("ETH_USD", "2500")
ANSWER = int(round(float(ETH_USD) * 10**DECIMALS))
ROUND_SECONDS = int(os.environ.get("ROUND_SECONDS", "1800"))
BASE = int(time.time()) - 1

SEL_DECIMALS = "0x313ce567"
SEL_LATEST = "0xfeaf968c"
SEL_ROUND = "0x9a6fc8f5"


def log(*parts: object) -> None:
    print(time.strftime("%H:%M:%S"), *parts, file=sys.stderr, flush=True)


def word(value: int) -> str:
    return f"{value:064x}"


def current_round() -> int:
    return 1 + max(0, int(time.time()) - BASE) // ROUND_SECONDS


def round_data(k: int) -> str:
    updated = BASE + (k - 1) * ROUND_SECONDS
    return "0x" + word(k) + word(ANSWER) + word(updated) + word(updated) + word(k)


def answer_feed_call(data: str) -> tuple[str | None, str | None]:
    data = data.lower()
    if data == SEL_DECIMALS:
        return "0x" + word(DECIMALS), None
    if data == SEL_LATEST:
        return round_data(current_round()), None
    if data.startswith(SEL_ROUND) and len(data) == 10 + 64:
        k = int(data[10:], 16)
        if 1 <= k <= current_round():
            return round_data(k), None
        return None, "execution reverted: no such round"
    return None, "execution reverted: unsupported feed call"


def forward(request: dict) -> dict:
    req = urllib.request.Request(ANVIL_RPC, data=json.dumps(request).encode(),
                                 headers={"Content-Type": "application/json"}, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=30) as res:
            return json.load(res)
    except (OSError, ValueError) as exc:
        return {"jsonrpc": "2.0", "id": request.get("id"),
                "error": {"code": -32000, "message": f"anvil unavailable: {exc}"}}


def handle(request: dict) -> dict:
    if not isinstance(request, dict):
        return {"jsonrpc": "2.0", "id": None, "error": {"code": -32600, "message": "invalid request"}}
    params = request.get("params") or []
    if (request.get("method") == "eth_call" and params and isinstance(params[0], dict)
            and str(params[0].get("to", "")).lower() == FEED):
        result, err = answer_feed_call(str(params[0].get("data") or params[0].get("input") or ""))
        if err:
            return {"jsonrpc": "2.0", "id": request.get("id"), "error": {"code": 3, "message": err}}
        return {"jsonrpc": "2.0", "id": request.get("id"), "result": result}
    return forward(request)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt: str, *args: object) -> None:
        pass

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length") or 0)
        try:
            payload = json.loads(self.rfile.read(min(length, 1 << 20)) or b"null")
        except ValueError:
            payload = None
        if isinstance(payload, list):
            out: object = [handle(r) for r in payload]
        elif payload is None:
            out = {"jsonrpc": "2.0", "id": None, "error": {"code": -32700, "message": "parse error"}}
        else:
            out = handle(payload)
        body = json.dumps(out).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main() -> None:
    server = ThreadingHTTPServer((HOST, PORT), Handler)
    server.daemon_threads = True
    log(f"price feed on http://{HOST}:{PORT}: {FEED} ETH/USD {ETH_USD} ({DECIMALS} decimals), "
        f"new round every {ROUND_SECONDS}s; other calls -> {ANVIL_RPC}")
    server.serve_forever()


if __name__ == "__main__":
    main()
