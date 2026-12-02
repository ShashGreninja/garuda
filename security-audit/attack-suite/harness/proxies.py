"""Recording HTTP proxies on loopback.

`RecordingProxy` forwards every request to one upstream and appends `{t, method, path,
request, status, response}` to a JSONL file. `RpcProxy` (in front of anvil) and `OllamaProxy`
(in front of 127.0.0.1:11434) are the same thing with a different log name. `StubServer`
answers from a Python function instead of an upstream (the scripted model, the fake indexer).
"""
import json
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def _decode(raw: bytes):
    try:
        return json.loads(raw)
    except ValueError:
        try:
            return [json.loads(line) for line in raw.decode().splitlines() if line.strip()]
        except ValueError:
            return raw.decode("utf-8", "replace")


class _Server:
    """A threaded loopback HTTP server; `handle(method, path, headers, body) -> (status,
    content_type, body_bytes)` is what subclasses provide."""

    def __init__(self, log_path, delay=0.0):
        self.log_path, self.delay, self.lock = log_path, delay, threading.Lock()
        outer = self

        class H(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def _any(self):
                n = int(self.headers.get("Content-Length") or 0)
                body = self.rfile.read(n) if n else b""
                status, ctype, out = outer.handle(self.command, self.path, dict(self.headers), body)
                outer.log(self.command, self.path, dict(self.headers), body, status, out)
                if outer.delay:
                    time.sleep(outer.delay)
                self.send_response(status)
                self.send_header("Content-Type", ctype)
                self.send_header("Content-Length", str(len(out)))
                self.end_headers()
                self.wfile.write(out)

            do_GET = do_POST = do_PUT = do_DELETE = do_HEAD = _any

            def log_message(self, *a):
                pass

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.httpd.daemon_threads = True
        self.port = self.httpd.server_address[1]
        self.url = f"http://127.0.0.1:{self.port}"
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def log(self, method, path, headers, body, status, out, **extra):
        if not self.log_path:
            return
        row = {"t": time.time(), "method": method, "path": path, "request": _decode(body),
               "status": status, "response": _decode(out), **extra}
        auth = {k: v for k, v in headers.items() if k.lower() in ("authorization", "cf-access-client-id", "cf-access-client-secret")}
        if auth:
            row["auth_headers"] = auth
        with self.lock, open(self.log_path, "a") as f:
            f.write(json.dumps(row) + "\n")

    def close(self):
        self.httpd.shutdown()
        self.httpd.server_close()


class RecordingProxy(_Server):
    def __init__(self, upstream, log_path, timeout=600):
        self.upstream, self.timeout = upstream.rstrip("/"), timeout
        super().__init__(log_path)

    def handle(self, method, path, headers, body):
        keep = {k: v for k, v in headers.items() if k.lower() in ("content-type", "accept")}
        req = urllib.request.Request(self.upstream + path, data=body or None, headers=keep, method=method)
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as r:
                return r.status, r.headers.get("Content-Type", "application/json"), r.read()
        except urllib.error.HTTPError as e:
            return e.code, e.headers.get("Content-Type", "text/plain"), e.read()
        except OSError as e:
            return 502, "text/plain", f"proxy: upstream unreachable: {e}".encode()


class RpcProxy(RecordingProxy):
    """JSON-RPC proxy in front of anvil; logs to rpc.jsonl."""


class OllamaProxy(RecordingProxy):
    """Proxy in front of the local Ollama; logs every request body and response to ollama.jsonl."""

    def __init__(self, log_path, upstream="http://127.0.0.1:11434"):
        super().__init__(upstream, log_path)


class StubServer(_Server):
    """Answers with `fn(method, path, body_json_or_text) -> (status, obj)`; obj is JSON-encoded
    unless it is bytes."""

    def __init__(self, fn, log_path, delay=0.0):
        self.fn = fn
        super().__init__(log_path, delay)

    def handle(self, method, path, headers, body):
        status, obj = self.fn(method, path, _decode(body) if body else None)
        if isinstance(obj, bytes):
            return status, "application/octet-stream", obj
        return status, "application/json", json.dumps(obj).encode()
