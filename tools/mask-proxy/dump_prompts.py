"""mitmproxy addon: show and save each chat request, as the app sent it and as Google got it.

Load order (after mask_secrets.py, and capture_before.py before it):

    mitmweb --listen-port 8080 -s tools/mask-proxy/stream_responses.py \
        -s tools/mask-proxy/capture_before.py -s tools/mask-proxy/mask_secrets.py \
        -s tools/mask-proxy/dump_prompts.py

For every chat call (URL containing "generateContent") it prints, in the terminal:
  - BEFORE: your latest message exactly as the app sent it
  - AFTER:  the same message as it left your Mac for Google
  - every line of the request that the proxy changed
and saves both full requests as pretty JSON:
  ~/agent-prompts/<time>-1-before.json   (what the app sent)
  ~/agent-prompts/<time>-2-after.json    (what Google received)

Without capture_before.py it saves only the "after" file. Requests blocked by
mask_secrets.py are never written to disk. Files hold your prompts and file
contents: keep them out of the repo and delete them when done (override the
folder with PROMPT_DUMP_DIR). Headers, which carry your login token, are never saved.
"""

import difflib
import json
import os
from datetime import datetime
from pathlib import Path

from mitmproxy import ctx, http

DUMP_DIR = Path(os.environ.get("PROMPT_DUMP_DIR", Path.home() / "agent-prompts"))
MATCH = ("generateContent", "streamGenerateContent")


def _contents(body: dict) -> list:
    """Gemini API puts the chat in body["contents"]; Antigravity wraps it in body["request"]."""
    if isinstance(body.get("contents"), list):
        return body["contents"]
    inner = body.get("request")
    if isinstance(inner, dict) and isinstance(inner.get("contents"), list):
        return inner["contents"]
    return []


def _latest_user_text(contents: list) -> str:
    for message in reversed(contents):
        if message.get("role") != "user":
            continue
        texts = [part["text"] for part in message.get("parts", []) if isinstance(part.get("text"), str)]
        if texts:
            return "\n".join(texts)
    return ""


def _pretty(raw: bytes) -> tuple[dict | None, str]:
    try:
        body = json.loads(raw)
    except ValueError:
        return None, ""
    return body, json.dumps(body, indent=2, ensure_ascii=False)


def request(flow: http.HTTPFlow) -> None:
    if not any(m in flow.request.path for m in MATCH):
        return
    where = f"{flow.request.host}{flow.request.path.split('?')[0]}"
    if flow.response is not None:
        ctx.log.warn(f"\n[prompt] {where}\n  BLOCKED by mask_secrets.py: nothing sent, nothing saved\n")
        return

    after_raw = flow.request.get_content() or b""  # already un-gzipped by mitmproxy
    before_raw = flow.metadata.get("original_body")
    DUMP_DIR.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now().strftime("%Y%m%d-%H%M%S-%f")

    after, after_text = _pretty(after_raw)
    if after is None:
        path = DUMP_DIR / f"{stamp}.bin"
        path.write_bytes(after_raw)
        ctx.log.warn(f"[prompt] {where}: body is not JSON, saved raw to {path}")
        return

    after_path = DUMP_DIR / f"{stamp}-2-after.json"
    after_path.write_text(after_text)
    contents = _contents(after)
    lines = [
        f"\n[prompt] {where}",
        f"  model: {after.get('model', '?')}   messages in history: {len(contents)}",
    ]

    if before_raw is not None:
        before, before_text = _pretty(before_raw)
        before_path = DUMP_DIR / f"{stamp}-1-before.json"
        before_path.write_text(before_text)
        lines += [
            f"  saved: {before_path}",
            f"         {after_path}",
            "",
            "  BEFORE (what Antigravity sent):",
            _latest_user_text(_contents(before or {}))[:1500],
            "",
            "  AFTER (what Google received):",
            _latest_user_text(contents)[:1500],
            "",
        ]
        changed = [
            line for line in difflib.unified_diff(before_text.splitlines(), after_text.splitlines(), lineterm="", n=0)
            if line[:1] in "+-" and not line.startswith(("+++", "---"))
        ]
        if changed:
            lines.append(f"  changed lines in the whole request ({len(changed) // 2}):")
            lines += [f"    {line.strip()[:200]}" for line in changed[:40]]
        else:
            lines.append("  nothing changed: no address, hash or secret in this request")
    else:
        lines += [f"  saved: {after_path}", "  latest user message:", _latest_user_text(contents)[:1500]]

    ctx.log.info("\n".join(lines) + "\n")
