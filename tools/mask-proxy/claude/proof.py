"""Proof that masking and demasking happen: a log of every exchange, and a viewer.

With MASK_PROOF=1 (run.sh proxy --show) the gateway appends one record per request to
~/.mask-proxy/proof.jsonl (0600; it holds real values, like the table):

  you_sent         the newest message as Claude Code sent it (real values)
  anthropic_saw    the same message as it left for Anthropic (placeholders)
  leak_check       every value ever masked, searched for in the WHOLE body that was sent
  anthropic_said   each text / tool_use block of the reply, as Anthropic sent it
  claude_code_got  the same blocks as Claude Code received them (restored)
  left_over        placeholders still in what Claude Code got (should be none)

With MASK_SHOW=1 the same thing is printed, short, in the proxy's terminal as it happens.

    uv run python proof.py          # the last 3 exchanges
    uv run python proof.py -n 10
    uv run python proof.py --all
"""

from __future__ import annotations

import json
import os
import re
import sys
import time
from pathlib import Path

STATE_DIR = Path(os.environ.get("MASK_STATE_DIR", Path.home() / ".mask-proxy"))
PROOF_PATH = Path(os.environ.get("MASK_PROOF_FILE", STATE_DIR / "proof.jsonl"))
MAX_TEXT = 4000
TOKEN = re.compile(r"(?:<|\\u003[cC])[A-Z][A-Z_]*_\d{1,6}(?:>|\\u003[eE])")

COLOR = sys.stdout.isatty() and os.environ.get("NO_COLOR") is None


def _c(code: str, text: str) -> str:
    return f"\033[{code}m{text}\033[0m" if COLOR else text


def green(t: str) -> str:
    return _c("32", t)


def red(t: str) -> str:
    return _c("1;31", t)


def dim(t: str) -> str:
    return _c("2", t)


def bold(t: str) -> str:
    return _c("1", t)


def mark(t: str) -> str:
    return _c("1;33", t)  # placeholders


def real(t: str) -> str:
    return _c("1;36", t)  # restored values


# ---- recording -------------------------------------------------------------


def render_message(message: dict) -> str:
    """One message as readable text: text, tool calls and tool results, cut to MAX_TEXT."""
    content = message.get("content")
    parts: list[str] = []
    if isinstance(content, str):
        parts.append(content)
    elif isinstance(content, list):
        for block in content:
            if not isinstance(block, dict):
                continue
            kind = block.get("type")
            if kind == "text":
                parts.append(block.get("text", ""))
            elif kind == "tool_use":
                parts.append(f"[tool_use {block.get('name', '')}] {json.dumps(block.get('input'), ensure_ascii=False)}")
            elif kind == "tool_result":
                inner = block.get("content")
                if isinstance(inner, list):
                    inner = " ".join(b.get("text", "") for b in inner if isinstance(b, dict))
                parts.append(f"[tool_result] {inner}")
            elif kind in ("thinking", "redacted_thinking"):
                parts.append(f"[{kind}, not changed]")
    text = "\n".join(p for p in parts if p)
    return text if len(text) <= MAX_TEXT else text[:MAX_TEXT] + f" … (+{len(text) - MAX_TEXT} chars)"


def append(record: dict) -> None:
    PROOF_PATH.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    fd = os.open(PROOF_PATH, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
    with os.fdopen(fd, "a") as f:
        f.write(json.dumps(record, ensure_ascii=False) + "\n")


def cut(text: str) -> str:
    return text if len(text) <= MAX_TEXT else text[:MAX_TEXT] + f" … (+{len(text) - MAX_TEXT} chars)"


# ---- live lines for the proxy terminal (MASK_SHOW=1) -----------------------------


def short(value: str, width: int = 60) -> str:
    value = value.replace("\n", " ")
    return value if len(value) <= width else value[: width - 1] + "…"


def show_request(record: dict, pairs: list[tuple[str, str]]) -> None:
    leak = record["leak_check"]
    verdict = green(f"leak check ✔ 0 of {leak['values_checked']} private values in {leak['bytes_sent']:,} bytes sent") \
        if not leak["leaked"] else red(f"leak check ✘ {', '.join(leak['leaked'])} sent in clear")
    print(f"{bold('→ to Anthropic')} {dim(record['model'])}  {verdict}", flush=True)
    for token, value in pairs:
        print(f"    {real(short(value, 48))}  ⇒  {mark(token)}", flush=True)
    for what in record.get("redacted", []):
        print(f"    {red('redacted for good:')} a {what}", flush=True)


def show_reply(record: dict, pairs: list[tuple[str, str]]) -> None:
    left = record["left_over"]
    verdict = green("placeholders left ✔ 0") if not left else red(f"placeholders left ✘ {', '.join(left)}")
    print(f"{bold('← to Claude Code')}  {verdict}", flush=True)
    for token, value in pairs:
        print(f"    {mark(token)}  ⇒  {real(short(value, 48))}", flush=True)


# ---- viewer ------------------------------------------------------------------


def highlight(text: str, values: list[str]) -> str:
    text = TOKEN.sub(lambda m: mark(m.group(0)), text)
    for value in sorted(set(values), key=len, reverse=True):
        if value:
            text = text.replace(value, real(value))
    return text


def indent(text: str) -> str:
    return "\n".join("    " + line for line in (text or dim("(empty)")).splitlines() or [dim("(empty)")])


def view(records: list[dict]) -> int:
    if not records:
        print(f"No exchanges in {PROOF_PATH} yet. Start the proxy with `run.sh proxy --show` and use Claude Code.")
        return 1
    bad = 0
    for n, r in enumerate(records, 1):
        values = list(r.get("values", {}).values())
        leak = r["leak_check"]
        print(bold(f"━━ exchange {n}/{len(records)}  {r['time']}  {r['model']}  "
                   f"({r.get('stream') and 'streamed' or 'not streamed'})"))
        print(bold("1. You (Claude Code) sent") + dim("  newest message only"))
        print(indent(highlight(r["you_sent"], values)))
        print(bold("2. Anthropic saw"))
        print(indent(highlight(r["anthropic_saw"], values)))
        if leak["leaked"]:
            bad += 1
            print("   " + red(f"✘ LEAK: {', '.join(leak['leaked'])} found in clear in the body sent"))
        else:
            print("   " + green(f"✔ none of the {leak['values_checked']} private values appears anywhere in the "
                              f"{leak['bytes_sent']:,} bytes sent (whole history, system prompt included)"))
        for what in r.get("redacted", []):
            print("   " + red(f"■ a {what} was redacted for good (not sent, cannot be restored)"))
        print(bold("3. Anthropic replied"))
        for b in r.get("anthropic_said", []):
            label = f"[{b['kind']}{' ' + b['name'] if b.get('name') else ''}] "
            print(indent(dim(label) + highlight(b["text"], values)))
        print(bold("4. Claude Code got") + dim("  placeholders swapped back"))
        for b in r.get("claude_code_got", []):
            label = f"[{b['kind']}{' ' + b['name'] if b.get('name') else ''}] "
            print(indent(dim(label) + highlight(b["text"], values)))
        if r["left_over"]:
            bad += 1
            print("   " + red(f"✘ placeholders not restored: {', '.join(r['left_over'])}"))
        else:
            print("   " + green("✔ no placeholder left in what Claude Code got"))
        print()
    print(green(f"{len(records)} exchange(s), all checks passed") if not bad else red(f"{bad} check(s) failed"))
    return 1 if bad else 0


def main(argv: list[str]) -> int:
    count = 3
    if "--all" in argv:
        count = 0
    elif "-n" in argv:
        count = int(argv[argv.index("-n") + 1])
    if not PROOF_PATH.exists():
        return view([])
    records = [json.loads(line) for line in PROOF_PATH.read_text().splitlines() if line.strip()]
    return view(records[-count:] if count else records)


def now() -> str:
    return time.strftime("%Y-%m-%d %H:%M:%S")


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
