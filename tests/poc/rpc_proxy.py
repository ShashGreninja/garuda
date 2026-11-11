"""A JSON-RPC proxy in front of anvil that lies in one chosen way (T1-T5 PoCs).

usage: python3 -I rpc_proxy.py <listen_port> <upstream_url> <mode>
modes:
  honest        forward everything
  nonce_plus1   eth_getTransactionCount answers one more than the truth
  lost_publish  eth_sendRawTransaction is forwarded, but the caller gets an error, and
                eth_getTransactionByHash answers null (a load-balanced RPC whose other
                backend hasn't seen the transaction yet, or a timeout after acceptance)
  gas_x1000     eth_gasPrice answers 1000x the truth
  chain_lie     eth_chainId answers Sepolia (0xaa36a7) whatever the upstream is
  slow_receipt  eth_getTransactionReceipt answers null for the first 16 polls (about 4 s)
"""

import json
import sys
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT, UPSTREAM, MODE = int(sys.argv[1]), sys.argv[2], sys.argv[3]
POLLS = {"n": 0}


def forward(body: bytes) -> dict:
    req = urllib.request.Request(UPSTREAM, body, {"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.loads(r.read())


def handle_one(call: dict) -> dict:
    method = call.get("method")
    if MODE == "slow_receipt" and method == "eth_getTransactionReceipt":
        POLLS["n"] += 1
        if POLLS["n"] <= 16:
            return {"jsonrpc": "2.0", "id": call.get("id"), "result": None}
    if MODE == "lost_publish" and method == "eth_getTransactionByHash":
        return {"jsonrpc": "2.0", "id": call.get("id"), "result": None}
    resp = forward(json.dumps(call).encode())
    if MODE == "nonce_plus1" and method == "eth_getTransactionCount" and "result" in resp:
        resp["result"] = hex(int(resp["result"], 16) + 1)
    if MODE == "gas_x1000" and method == "eth_gasPrice" and "result" in resp:
        resp["result"] = hex(int(resp["result"], 16) * 1000)
    if MODE == "chain_lie" and method == "eth_chainId":
        resp["result"] = "0xaa36a7"
    if MODE == "lost_publish" and method == "eth_sendRawTransaction":
        return {"jsonrpc": "2.0", "id": call.get("id"),
                "error": {"code": -32000, "message": "upstream timeout"}}
    return resp


class H(BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        out = [handle_one(c) for c in body] if isinstance(body, list) else handle_one(body)
        data = json.dumps(out).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *a):
        pass


ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
