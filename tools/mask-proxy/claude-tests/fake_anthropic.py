"""A fake Anthropic API for the proxy tests: records what reaches "Anthropic" and answers
with the placeholders it was sent, split over stream deltas the way a real stream can.

    python fake_anthropic.py PORT RECORD.jsonl
"""

import json
import re
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

TOKEN = re.compile(r"<[A-Z][A-Z_]*_\d+>")
RECORD = sys.argv[2] if len(sys.argv) > 2 else "record.jsonl"


def tokens_in(body: dict) -> list[str]:
    return sorted(set(TOKEN.findall(json.dumps(body.get("messages", []), ensure_ascii=False))))


def sse(name: str, payload: dict) -> bytes:
    return f"event: {name}\ndata: {json.dumps(payload)}\n\n".encode()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))))
        with open(RECORD, "a") as f:
            f.write(json.dumps({"path": self.path, "headers": dict(self.headers), "body": body}) + "\n")
        toks = tokens_in(body) or ["<NONE_0>"]
        first = toks[0]
        who = next((t for t in toks if t.startswith("<PRIVATE_WORD_")), first)
        addr = next((t for t in toks if t.startswith("<ETH_ADDRESS_")), first)
        text = f"Paying {who} at {addr} now."
        tool_input = {"file_path": "/tmp/plan.json",
                      "content": json.dumps({"script": f"pay({addr}, 0.01)", "user_text": f"pay {who} 0.01", "all": toks})}
        if self.path.endswith("count_tokens"):
            return self._json({"input_tokens": 42})
        if not body.get("stream"):
            return self._json(
                {
                    "id": "msg_1", "type": "message", "role": "assistant", "model": body.get("model"),
                    "content": [
                        {"type": "thinking", "thinking": f"think {first}", "signature": "sig"},
                        {"type": "text", "text": text},
                        {"type": "tool_use", "id": "tu_1", "name": "Write", "input": tool_input},
                    ],
                    "stop_reason": "tool_use", "stop_sequence": None,
                    "usage": {"input_tokens": 10, "output_tokens": 10},
                }
            )
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        frames = [sse("message_start", {"type": "message_start", "message": {
            "id": "msg_1", "type": "message", "role": "assistant", "model": body.get("model"), "content": [],
            "stop_reason": None, "stop_sequence": None, "usage": {"input_tokens": 10, "output_tokens": 0}}})]
        frames.append(sse("content_block_start", {"type": "content_block_start", "index": 0,
                                                  "content_block": {"type": "thinking", "thinking": "", "signature": ""}}))
        frames.append(sse("content_block_delta", {"type": "content_block_delta", "index": 0,
                                                  "delta": {"type": "thinking_delta", "thinking": f"think {first}"}}))
        frames.append(sse("content_block_delta", {"type": "content_block_delta", "index": 0,
                                                  "delta": {"type": "signature_delta", "signature": "sig"}}))
        frames.append(sse("content_block_stop", {"type": "content_block_stop", "index": 0}))
        frames.append(sse("content_block_start", {"type": "content_block_start", "index": 1,
                                                  "content_block": {"type": "text", "text": ""}}))
        for i in range(0, len(text), 3):  # 3 characters per delta: every token gets split
            frames.append(sse("content_block_delta", {"type": "content_block_delta", "index": 1,
                                                      "delta": {"type": "text_delta", "text": text[i:i + 3]}}))
        frames.append(sse("content_block_stop", {"type": "content_block_stop", "index": 1}))
        frames.append(sse("content_block_start", {"type": "content_block_start", "index": 2,
                                                  "content_block": {"type": "tool_use", "id": "tu_1", "name": "Write", "input": {}}}))
        partial = json.dumps(tool_input)
        for i in range(0, len(partial), 5):
            frames.append(sse("content_block_delta", {"type": "content_block_delta", "index": 2,
                                                      "delta": {"type": "input_json_delta", "partial_json": partial[i:i + 5]}}))
        frames.append(sse("content_block_stop", {"type": "content_block_stop", "index": 2}))
        frames.append(sse("message_delta", {"type": "message_delta", "delta": {"stop_reason": "tool_use", "stop_sequence": None},
                                            "usage": {"output_tokens": 20}}))
        frames.append(sse("message_stop", {"type": "message_stop"}))
        raw = b"".join(frames)
        for i in range(0, len(raw), 37):  # and the bytes arrive in odd pieces
            self.wfile.write(raw[i:i + 37])
            self.wfile.flush()

    def _json(self, obj):
        raw = json.dumps(obj).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
