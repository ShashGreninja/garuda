"""Start the LiteLLM proxy with masking, behind a small ASGI wrapper.

LiteLLM runs guardrails on /v1/messages but not on /v1/messages/count_tokens, which
Claude Code also calls and which LiteLLM forwards to Anthropic with the whole
conversation in it. The wrapper masks that body itself, and refuses every route Claude
Code doesn't need, so no other LiteLLM route (the /anthropic pass-through,
/chat/completions, ...) can carry unmasked text out.

    uv run python serve.py            # run.sh does this, with the settings it needs
"""

from __future__ import annotations

import json
import os
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
os.environ.setdefault("CONFIG_FILE_PATH", str(HERE / "config.yaml"))

ALLOWED = {
    "/v1/messages",  # masked by eth_guard.ClaudeMaskGuardrail
    "/v1/messages/count_tokens",  # masked here
    "/api/event_logging/batch",  # LiteLLM's stub: answers locally, sends nothing
    "/v1/models",
    "/health/liveliness",
    "/health/readiness",
}
MASK_HERE = {"/v1/messages/count_tokens"}
MAX_BODY = 64 * 1024 * 1024


async def _reply(send, status: int, message: str) -> None:
    body = json.dumps({"type": "error", "error": {"type": "mask_proxy", "message": message}}).encode()
    await send({"type": "http.response.start", "status": status,
                "headers": [(b"content-type", b"application/json"), (b"content-length", str(len(body)).encode())]})
    await send({"type": "http.response.body", "body": body})


class MaskingApp:
    def __init__(self, app) -> None:
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope["type"] != "http":
            return await self.app(scope, receive, send)
        path = scope.get("path", "")
        if path not in ALLOWED:
            return await _reply(send, 404, f"{path} is not available through the mask proxy")
        if path not in MASK_HERE or scope.get("method") != "POST":
            return await self.app(scope, receive, send)

        chunks, size, more = [], 0, True
        while more:
            message = await receive()
            if message["type"] == "http.disconnect":
                return
            chunks.append(message.get("body", b""))
            size += len(chunks[-1])
            if size > MAX_BODY:
                return await _reply(send, 413, "request too large")
            more = message.get("more_body", False)
        try:
            data = json.loads(b"".join(chunks))
        except ValueError:
            return await _reply(send, 400, "body is not JSON")
        if isinstance(data, dict):
            from eth_guard import masker

            masker().mask_request(data)
        body = json.dumps(data, ensure_ascii=False).encode()
        headers = [(k, v) for k, v in scope["headers"] if k.lower() != b"content-length"]
        headers.append((b"content-length", str(len(body)).encode()))
        scope = dict(scope, headers=headers)
        sent = False

        async def replay():
            nonlocal sent
            if sent:
                return await receive()
            sent = True
            return {"type": "http.request", "body": body, "more_body": False}

        return await self.app(scope, replay, send)


def main() -> None:
    import uvicorn
    from litellm.proxy.proxy_server import app

    host = os.environ.get("MASK_HOST", "127.0.0.1")
    if host not in ("127.0.0.1", "::1", "localhost"):
        sys.exit("the mask proxy only listens on this machine (MASK_HOST must be 127.0.0.1)")
    uvicorn.run(MaskingApp(app), host=host, port=int(os.environ.get("MASK_PORT", "4000")),
                log_level=os.environ.get("MASK_LOG_LEVEL", "warning"))


if __name__ == "__main__":
    main()
