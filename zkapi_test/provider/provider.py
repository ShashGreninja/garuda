"""Local OpenRouter stand-in for the zkAPI anvil test: Ollama behind a fake bill.

ANVIL TEST ONLY. Python standard library only; run with `python3 -I`.

It serves, on 127.0.0.1 only:
  * the OpenRouter Management key API that zkapi serverd uses to mint, read,
    disable and delete short-lived runtime keys (Bearer = management key);
  * POST /v1/chat/completions for those runtime keys, forwarded to Ollama with a
    deterministic fake cost added to the usage and counted against the key;
  * GET /v1/models and the issuer policy routes the Go client reads
    (/chat/model-tickets, /chat/pinned-models).

See README.md for the billing rule and the flags serverd needs.
"""

from __future__ import annotations

import datetime as dt
import json
import os
import secrets
import sys
import threading
import time
import urllib.error
import urllib.request
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

HOST = "127.0.0.1"
PORT = int(os.environ.get("PROVIDER_PORT", "43180"))
OLLAMA_URL = os.environ.get("OLLAMA_URL", "http://127.0.0.1:11434").rstrip("/")
MANAGEMENT_KEY = os.environ.get("PROVIDER_MANAGEMENT_KEY", "local-only-management-key")
STATE_DIR = os.environ.get(
    "PROVIDER_STATE_DIR", os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "run", "provider")
)
# Fake billing (USD). Deterministic: cost = max(MIN, tokens * PER_1K / 1000).
USD_PER_1K_TOKENS = float(os.environ.get("FAKE_USD_PER_1K_TOKENS", "0.002"))
MIN_USD_PER_CALL = float(os.environ.get("FAKE_MIN_USD_PER_CALL", "0.0001"))

# Model ids clients may ask for: the wallet's Preferences presets, walletd's default and
# every installed Ollama model. A request for an installed Ollama model (e.g. qwen3:8b,
# gemma4:e2b) is answered by that model, so changing the wallet's model setting really
# changes the model; any other id is answered by OLLAMA_MODEL.
PRESET_MODELS = [
    "qwen/qwen3.8-27b",
    "gpt-4.1-mini",
    "meta-llama/llama-3.3-70b-instruct",
    "qwen2.5:7b-instruct",
    "openai/gpt-4o-mini",
]
PREFERRED_OLLAMA = ["qwen2.5:7b-instruct", "qwen3:8b"]
MAX_BODY = 4 << 20
# Ollama's OpenAI endpoint ignores num_ctx and cuts prompts at its 4096 default (the
# P-LLM's system prompt alone is ~7000 tokens), so installed models go through the native
# /api/chat with this context, as the wallet's local path does (PLLM_NUM_CTX 16384).
NUM_CTX = int(os.environ.get("PROVIDER_NUM_CTX", "16384"))


def log(*parts: object) -> None:
    print(time.strftime("%H:%M:%S"), *parts, file=sys.stderr, flush=True)


def installed_ollama_models() -> list[str]:
    try:
        with urllib.request.urlopen(OLLAMA_URL + "/api/tags", timeout=10) as res:
            return [m["name"] for m in json.load(res).get("models", [])]
    except (OSError, ValueError, KeyError) as exc:
        sys.exit(f"cannot list Ollama models at {OLLAMA_URL}: {exc}")


OLLAMA_INSTALLED = installed_ollama_models()


def pick_ollama_model() -> str:
    chosen = os.environ.get("OLLAMA_MODEL", "").strip()
    if chosen:
        return chosen
    names = OLLAMA_INSTALLED
    for name in PREFERRED_OLLAMA:
        if name in names:
            return name
    if not names:
        sys.exit("Ollama has no models installed; pull one or set OLLAMA_MODEL")
    return names[0]


OLLAMA_MODEL = pick_ollama_model()
MODEL_IDS = sorted(
    set(PRESET_MODELS + [OLLAMA_MODEL] + OLLAMA_INSTALLED)
    | {m.strip() for m in os.environ.get("PROVIDER_EXTRA_MODELS", "").split(",") if m.strip()}
)


class KeyStore:
    """Runtime keys, kept in memory and mirrored to keys.json (0600) so that a
    provider restart doesn't strand a lease serverd still has to settle."""

    def __init__(self, path: str) -> None:
        self.path = path
        self.lock = threading.Lock()
        self.keys: dict[str, dict] = {}  # hash -> record
        try:
            with open(path, encoding="utf-8") as f:
                self.keys = json.load(f)
        except FileNotFoundError:
            pass

    def save(self) -> None:  # caller holds the lock
        tmp = self.path + ".tmp"
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump(self.keys, f)
        os.replace(tmp, self.path)

    @staticmethod
    def public(rec: dict) -> dict:
        return {
            "hash": rec["hash"],
            "name": rec["name"],
            "label": rec["name"],
            "limit": rec["limit"],
            "limit_remaining": max(0.0, rec["limit"] - rec["usage"]),
            "usage": rec["usage"],
            "byok_usage": 0.0,
            "expires_at": rec["expires_at"],
            "include_byok_in_limit": rec["include_byok_in_limit"],
            "disabled": rec["disabled"],
            "created_at": rec["created_at"],
        }


def parse_iso(value: str) -> float:
    return dt.datetime.fromisoformat(value.replace("Z", "+00:00")).timestamp()


def fake_cost(usage: dict | None, fallback_tokens: int) -> float:
    tokens = fallback_tokens
    if isinstance(usage, dict):
        tokens = int(usage.get("prompt_tokens") or 0) + int(usage.get("completion_tokens") or 0)
    return round(max(MIN_USD_PER_CALL, tokens * USD_PER_1K_TOKENS / 1000.0), 9)


STORE: KeyStore


class Handler(BaseHTTPRequestHandler):
    server_version = "zkapi-anvil-provider/1"
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt: str, *args: object) -> None:
        log(self.address_string(), fmt % args)

    # ---- helpers -------------------------------------------------------
    def send_json(self, status: int, value: object) -> None:
        body = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        if status >= 400:
            # An early rejection may leave the request body unread; never let
            # it be parsed as the next request on a kept-alive connection.
            self.send_header("Connection", "close")
            self.close_connection = True
        self.end_headers()
        self.wfile.write(body)

    def error(self, status: int, message: str) -> None:
        self.send_json(status, {"error": {"code": status, "message": message}})

    def read_json(self) -> object:
        length = int(self.headers.get("Content-Length") or 0)
        if length > MAX_BODY:
            raise ValueError("request too large")
        raw = self.rfile.read(length) if length else b""
        return json.loads(raw or b"{}")

    def bearer(self) -> str:
        auth = self.headers.get("Authorization", "")
        return auth[7:] if auth.startswith("Bearer ") else ""

    # ---- routing -------------------------------------------------------
    def do_GET(self) -> None:
        url = urlsplit(self.path)
        path = url.path.rstrip("/") or "/"
        if path == "/health":
            return self.send_json(200, {"ok": True, "ollama_model": OLLAMA_MODEL,
                                        "ollama_installed": OLLAMA_INSTALLED,
                                        "models": MODEL_IDS})
        if path in ("/v1/models", "/api/v1/models"):
            return self.send_json(200, {"object": "list", "data": [
                {"id": m, "object": "model", "owned_by": "local-ollama", "name": m}
                for m in MODEL_IDS]})
        if path == "/chat/model-tickets":
            return self.send_json(200, {m: 1 for m in MODEL_IDS})
        if path == "/chat/pinned-models":
            return self.send_json(200, {"disabled_models": []})
        if path == "/v1/keys":
            if not self.management_ok():
                return
            offset = int(parse_qs(url.query).get("offset", ["0"])[0] or 0)
            with STORE.lock:
                rows = [KeyStore.public(r) for r in STORE.keys.values() if not r["deleted"]]
            rows.sort(key=lambda r: r["created_at"])
            return self.send_json(200, {"data": rows[offset:offset + 100]})
        if path.startswith("/v1/keys/"):
            if not self.management_ok():
                return
            with STORE.lock:
                rec = STORE.keys.get(path[len("/v1/keys/"):])
                if not rec or rec["deleted"]:
                    return self.error(404, "unknown key")
                return self.send_json(200, {"data": KeyStore.public(rec)})
        self.error(404, "not found")

    def do_POST(self) -> None:
        path = urlsplit(self.path).path.rstrip("/")
        if path == "/v1/keys":
            return self.create_key()
        if path == "/v1/chat/completions":
            return self.chat()
        self.error(404, "not found")

    def do_PATCH(self) -> None:
        path = urlsplit(self.path).path.rstrip("/")
        if not path.startswith("/v1/keys/") or not self.management_ok():
            return None if path.startswith("/v1/keys/") else self.error(404, "not found")
        try:
            body = self.read_json()
        except ValueError:
            return self.error(400, "invalid JSON")
        with STORE.lock:
            rec = STORE.keys.get(path[len("/v1/keys/"):])
            if not rec or rec["deleted"]:
                return self.error(404, "unknown key")
            if "disabled" in body:
                rec["disabled"] = bool(body["disabled"])
            STORE.save()
            log("key", rec["hash"], "disabled" if rec["disabled"] else "enabled",
                f"usage=${rec['usage']:.6f}")
            return self.send_json(200, {"data": KeyStore.public(rec)})

    def do_DELETE(self) -> None:
        path = urlsplit(self.path).path.rstrip("/")
        if not path.startswith("/v1/keys/"):
            return self.error(404, "not found")
        if not self.management_ok():
            return
        with STORE.lock:
            rec = STORE.keys.get(path[len("/v1/keys/"):])
            if not rec or rec["deleted"]:
                return self.error(404, "unknown key")
            rec["deleted"] = True
            STORE.save()
            log("key", rec["hash"], f"deleted, final usage=${rec['usage']:.6f}")
        self.send_json(200, {"deleted": True})

    # ---- management ----------------------------------------------------
    def management_ok(self) -> bool:
        if not secrets.compare_digest(self.bearer(), MANAGEMENT_KEY):
            self.error(401, "management key required")
            return False
        return True

    def create_key(self) -> None:
        if not self.management_ok():
            return
        try:
            body = self.read_json()
            limit = float(body["limit"])
            expires_at = str(body["expires_at"])
            expiry = parse_iso(expires_at)
        except (ValueError, KeyError, TypeError):
            return self.error(400, "need name, limit and expires_at")
        if not (limit > 0) or expiry <= time.time():
            return self.error(400, "limit must be positive and expires_at in the future")
        rec = {
            "hash": uuid.uuid4().hex,
            "key": "sk-anvil-" + secrets.token_hex(24),
            "name": str(body.get("name", "")),
            "limit": limit,
            "expires_at": expires_at,
            "expiry": expiry,
            "include_byok_in_limit": bool(body.get("include_byok_in_limit", False)),
            "disabled": False,
            "deleted": False,
            "usage": 0.0,
            "calls": 0,
            "created_at": dt.datetime.now(dt.timezone.utc).isoformat(),
        }
        with STORE.lock:
            STORE.keys[rec["hash"]] = rec
            STORE.save()
        log("key", rec["hash"], f"issued limit=${limit} expires={expires_at}")
        self.send_json(200, {"key": rec["key"], "data": KeyStore.public(rec)})

    # ---- inference -----------------------------------------------------
    def runtime_key(self) -> dict | None:
        token = self.bearer()
        with STORE.lock:
            for rec in STORE.keys.values():
                if token and secrets.compare_digest(rec["key"], token):
                    break
            else:
                self.error(401, "invalid runtime key")
                return None
            if rec["deleted"] or rec["disabled"]:
                self.error(401, "runtime key is disabled")
                return None
            if rec["expiry"] <= time.time():
                self.error(401, "runtime key expired")
                return None
            if rec["usage"] + MIN_USD_PER_CALL > rec["limit"]:
                self.error(402, "runtime key spending limit reached")
                return None
            return rec

    def charge(self, rec: dict, cost: float) -> None:
        with STORE.lock:
            rec["usage"] = round(rec["usage"] + cost, 9)
            rec["calls"] += 1
            STORE.save()
            log("key", rec["hash"], f"call {rec['calls']} cost=${cost:.6f} usage=${rec['usage']:.6f}/{rec['limit']}")

    def chat(self) -> None:
        rec = self.runtime_key()
        if rec is None:
            return
        try:
            body = self.read_json()
        except ValueError:
            return self.error(400, "invalid JSON")
        if not isinstance(body, dict) or not isinstance(body.get("messages"), list):
            return self.error(400, "messages required")
        requested = str(body.get("model") or OLLAMA_MODEL)
        body["model"] = requested if requested in OLLAMA_INSTALLED else OLLAMA_MODEL
        log("chat", f"requested={requested}", f"ollama={body['model']}",
            f"response_format={(body.get('response_format') or {}).get('type')}")
        stream = bool(body.get("stream"))
        if stream:
            opts = dict(body.get("stream_options") or {})
            opts["include_usage"] = True
            body["stream_options"] = opts
        if body["model"] in OLLAMA_INSTALLED:
            return self.native_chat(rec, body, requested, stream)
        req = urllib.request.Request(
            OLLAMA_URL + "/v1/chat/completions", data=json.dumps(body).encode(),
            headers={"Content-Type": "application/json"}, method="POST")
        try:
            upstream = urllib.request.urlopen(req, timeout=600)
        except urllib.error.HTTPError as exc:
            detail = exc.read()[:500].decode(errors="replace")
            self.charge(rec, MIN_USD_PER_CALL)
            return self.error(exc.code, f"ollama: {detail}")
        except OSError as exc:
            return self.error(502, f"ollama unreachable: {exc}")
        with upstream:
            if not stream:
                data = json.load(upstream)
                cost = fake_cost(data.get("usage"), 0)
                self.charge(rec, cost)
                data["model"] = requested
                data.setdefault("usage", {})["cost"] = cost
                return self.send_json(200, data)
            self.relay_stream(rec, upstream, requested)

    def native_chat(self, rec: dict, body: dict, requested: str, stream: bool) -> None:
        """One non-streamed /api/chat call with num_ctx and the schema as `format`,
        answered in OpenAI shape (as one SSE chunk plus a usage chunk when streamed)."""
        options = {"num_ctx": NUM_CTX}
        for k in ("temperature", "top_p"):
            if body.get(k) is not None:
                options[k] = body[k]
        if body.get("max_tokens") is not None:
            options["num_predict"] = body["max_tokens"]
        native = {"model": body["model"], "messages": body["messages"], "stream": False,
                  "options": options}
        fmt = body.get("response_format") or {}
        if fmt.get("type") == "json_schema":
            native["format"] = (fmt.get("json_schema") or {}).get("schema") or "json"
        elif fmt.get("type") == "json_object":
            native["format"] = "json"
        req = urllib.request.Request(
            OLLAMA_URL + "/api/chat", data=json.dumps(native).encode(),
            headers={"Content-Type": "application/json"}, method="POST")
        try:
            with urllib.request.urlopen(req, timeout=600) as res:
                out = json.load(res)
        except urllib.error.HTTPError as exc:
            detail = exc.read()[:500].decode(errors="replace")
            self.charge(rec, MIN_USD_PER_CALL)
            return self.error(exc.code, f"ollama: {detail}")
        except OSError as exc:
            return self.error(502, f"ollama unreachable: {exc}")
        usage = {"prompt_tokens": out.get("prompt_eval_count", 0),
                 "completion_tokens": out.get("eval_count", 0)}
        usage["total_tokens"] = usage["prompt_tokens"] + usage["completion_tokens"]
        usage["cost"] = fake_cost(usage, 0)
        self.charge(rec, usage["cost"])
        log("chat", f"ollama={body['model']}", f"prompt_tokens={usage['prompt_tokens']}",
            f"completion_tokens={usage['completion_tokens']}",
            f"seconds={out.get('total_duration', 0) / 1e9:.1f}")
        content = (out.get("message") or {}).get("content", "")
        cid, created = "chatcmpl-" + uuid.uuid4().hex[:24], int(time.time())
        if not stream:
            return self.send_json(200, {
                "id": cid, "object": "chat.completion", "created": created, "model": requested,
                "choices": [{"index": 0, "message": {"role": "assistant", "content": content},
                             "finish_reason": "stop"}],
                "usage": usage})
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True
        chunks = [
            {"choices": [{"index": 0, "delta": {"role": "assistant", "content": content},
                          "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
            {"choices": [], "usage": usage},
        ]
        try:
            for c in chunks:
                c.update({"id": cid, "object": "chat.completion.chunk", "created": created,
                          "model": requested})
                self.wfile.write(("data: " + json.dumps(c) + "\n\n").encode())
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass

    def relay_stream(self, rec: dict, upstream, requested: str) -> None:
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True
        usage = None
        streamed = 0
        try:
            for raw in upstream:
                line = raw.decode("utf-8", errors="replace").rstrip("\r\n")
                if line.startswith("data: ") and line[6:].strip() != "[DONE]":
                    try:
                        chunk = json.loads(line[6:])
                    except ValueError:
                        chunk = None
                    if isinstance(chunk, dict):
                        chunk["model"] = requested
                        for choice in chunk.get("choices") or []:
                            streamed += len(str((choice.get("delta") or {}).get("content") or ""))
                        if chunk.get("usage"):
                            usage = chunk["usage"]
                            usage["cost"] = fake_cost(usage, 0)
                        line = "data: " + json.dumps(chunk)
                self.wfile.write((line + "\n").encode())
                if not line:
                    self.wfile.flush()
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass
        finally:
            # No usage chunk (client disconnected early): bill ~4 chars per token.
            self.charge(rec, usage["cost"] if usage else fake_cost(None, streamed // 4))


def main() -> None:
    global STORE
    os.makedirs(STATE_DIR, mode=0o700, exist_ok=True)
    STORE = KeyStore(os.path.join(STATE_DIR, "keys.json"))
    server = ThreadingHTTPServer((HOST, PORT), Handler)
    server.daemon_threads = True
    log(f"provider on http://{HOST}:{PORT} -> Ollama {OLLAMA_URL} model {OLLAMA_MODEL}; "
        f"models {', '.join(MODEL_IDS)}; billing ${USD_PER_1K_TOKENS}/1k tokens, min ${MIN_USD_PER_CALL}")
    server.serve_forever()


if __name__ == "__main__":
    main()
