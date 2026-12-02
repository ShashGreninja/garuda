"""LiteLLM guardrail: mask Claude Code's requests with `masker.Masker`, restore the replies.

LiteLLM's own Presidio guardrail masks only text blocks and restores only text, so tool
results (file reads, command output) would leave unmasked and tool calls (a `wallet submit`
plan file, say) would come back with placeholders in them. This one walks the whole
Anthropic body and restores tool_use input too, streamed or not.

MASK_SHOW=1 prints every swap in the proxy's terminal; MASK_PROOF=1 records each exchange
for `proof.py` (both set by `run.sh proxy --show`).

Loaded by config.yaml as `eth_guard.ClaudeMaskGuardrail`.
"""

from __future__ import annotations

import copy
import json
import logging
import os
from collections import OrderedDict
from collections.abc import AsyncGenerator, AsyncIterable

from litellm.integrations.custom_guardrail import CustomGuardrail

import proof
from masker import Masker, redact_secrets, summary

log = logging.getLogger("claude_mask")
if not log.handlers:
    handler = logging.StreamHandler()
    handler.setFormatter(logging.Formatter("[mask] %(message)s"))
    log.addHandler(handler)
    log.setLevel(logging.INFO)
    log.propagate = False

SHOW = os.environ.get("MASK_SHOW") == "1"
PROOF = os.environ.get("MASK_PROOF") == "1"

_MASKER: Masker | None = None
# request body id -> its half-made proof record, until the reply arrives
_PENDING: OrderedDict[int, tuple[dict, dict]] = OrderedDict()


def masker() -> Masker:
    global _MASKER
    if _MASKER is None:
        _MASKER = Masker()
    return _MASKER


def _start_record(data: dict, before: dict, stats: dict) -> dict:
    m = masker()
    after = data["messages"][-1]
    sent = json.dumps({"system": data.get("system"), "messages": data.get("messages")}, ensure_ascii=False)
    saw = proof.render_message(after)
    pairs = m.tokens_in(saw)
    record = {
        "time": proof.now(),
        "model": str(data.get("model", "?")),
        "stream": bool(data.get("stream")),
        # secrets never reach disk, not even in the proof log: shown as [REDACTED_...] here too
        "you_sent": redact_secrets(proof.render_message(before))[0],
        "anthropic_saw": saw,
        "leak_check": {"values_checked": len(m.table.token_to_real), "bytes_sent": len(sent.encode()),
                       "leaked": m.leaks(sent)},
        "redacted": sorted(set(stats["secrets"])),
        "masked_in_request": stats["masked"],
        "values": dict(pairs),
    }
    if SHOW:
        proof.show_request(record, pairs)
    return record


def _finish_record(record: dict, blocks: list[dict]) -> None:
    m = masker()
    record["anthropic_said"] = [{"kind": b["kind"], "name": b["name"], "text": proof.cut(b["upstream"])} for b in blocks]
    record["claude_code_got"] = [{"kind": b["kind"], "name": b["name"], "text": proof.cut(b["delivered"])} for b in blocks]
    said = "".join(b["upstream"] for b in blocks)
    got = "".join(b["delivered"] for b in blocks)
    pairs = m.tokens_in(said)
    record["values"].update(pairs)
    record["left_over"] = [token for token, _ in m.tokens_in(got)]
    if SHOW:
        proof.show_reply(record, pairs)
    if PROOF:
        proof.append(record)


def _blocks_of_message(before: dict, after: dict) -> list[dict]:
    blocks = []
    for b, a in zip(before.get("content") or [], after.get("content") or []):
        if not isinstance(b, dict) or b.get("type") not in ("text", "tool_use"):
            continue
        if b["type"] == "text":
            up, down = b.get("text", ""), a.get("text", "")
        else:
            up, down = json.dumps(b.get("input"), ensure_ascii=False), json.dumps(a.get("input"), ensure_ascii=False)
        blocks.append({"kind": b["type"], "name": b.get("name", ""), "upstream": up, "delivered": down})
    return blocks


class ClaudeMaskGuardrail(CustomGuardrail):
    def __init__(self, **kwargs) -> None:
        super().__init__(**kwargs)
        masker()  # load the table and the recognizers at start, not on the first request
        if SHOW or PROOF:
            log.info("showing every swap%s", f"; proof log: {proof.PROOF_PATH}" if PROOF else "")

    async def async_pre_call_hook(self, user_api_key_dict, cache, data: dict, call_type):
        if not isinstance(data, dict) or not data.get("messages"):
            return data
        before = copy.deepcopy(data["messages"][-1]) if (SHOW or PROOF) else None
        stats = masker().mask_request(data)
        if not SHOW and (stats["masked"] or stats["secrets"]):
            log.info("request to %s: %s", data.get("model", "?"), summary(stats))
        for what in sorted(set(stats["secrets"])):
            log.warning("a %s was in this conversation; it was redacted and never sent", what)
        if before is not None:
            _PENDING[id(data)] = (data, _start_record(data, before, stats))
            while len(_PENDING) > 64:
                _PENDING.popitem(last=False)
        return data

    def _take(self, data) -> dict | None:
        entry = _PENDING.pop(id(data), None)
        return entry[1] if entry else None

    async def async_post_call_success_hook(self, data, user_api_key_dict, response):
        if isinstance(response, dict) and response.get("type") == "message":
            record = self._take(data)
            before = copy.deepcopy(response) if record is not None else None
            masker().restore_message(response)
            if record is not None:
                _finish_record(record, _blocks_of_message(before, response))
        return response

    async def async_post_call_streaming_iterator_hook(
        self, user_api_key_dict, response: AsyncIterable, request_data: dict
    ) -> AsyncGenerator:
        restorer = masker().stream_restorer()
        async for chunk in response:
            if isinstance(chunk, (bytes, str)):
                out = restorer.feed(chunk)
                if out:
                    yield out
            else:
                # A parsed chunk (a /chat/completions stream): not the route Claude Code uses.
                yield chunk
        tail = restorer.finish()
        if tail:
            yield tail
        masker().remember_stream(restorer.blocks())
        record = self._take(request_data)
        if record is not None:
            _finish_record(record, restorer.blocks())
        elif restorer.restored and not SHOW:
            log.info("reply: restored placeholders in %d piece(s)", restorer.restored)
