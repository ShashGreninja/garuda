"""Tiny Gemini chat, the test client for the mask proxy.

Step 1: it talks to Gemini directly. Later steps point GEMINI_BASE_URL at the
local proxy instead, without changing this file.

Uses only the standard library and the plain REST API, so every byte it sends
is easy to see and easy to route through a proxy.

    export GEMINI_API_KEY=...        # your own key, typed in your terminal only
    uv run --no-project tools/mask-proxy/chat.py

Optional:
    GEMINI_MODEL     model id (default: gemini-flash-latest)
    GEMINI_BASE_URL  where to send requests (default: Google's API)
"""

import json
import os
import sys
import urllib.error
import urllib.request

BASE_URL = os.environ.get("GEMINI_BASE_URL", "https://generativelanguage.googleapis.com").rstrip("/")
MODEL = os.environ.get("GEMINI_MODEL", "gemini-flash-latest")
API_KEY = os.environ.get("GEMINI_API_KEY", "")


def ask(history: list[dict]) -> str:
    """Send the whole conversation, return the model's reply text."""
    url = f"{BASE_URL}/v1beta/models/{MODEL}:generateContent"
    body = json.dumps({"contents": history}).encode()
    request = urllib.request.Request(
        url,
        data=body,
        headers={"Content-Type": "application/json", "x-goog-api-key": API_KEY},
        method="POST",
    )
    with urllib.request.urlopen(request, timeout=60) as response:
        data = json.load(response)
    parts = data["candidates"][0]["content"]["parts"]
    return "".join(part.get("text", "") for part in parts if not part.get("thought"))


def main() -> None:
    if not API_KEY:
        sys.exit("Set GEMINI_API_KEY in this terminal first (export GEMINI_API_KEY=...).")

    print(f"Gemini chat: model {MODEL}, sending to {BASE_URL}")
    print("Type a message. 'exit' or Ctrl+D to quit.\n")

    history: list[dict] = []  # the API is stateless: we resend all of this every turn
    while True:
        try:
            text = input("you> ").strip()
        except (EOFError, KeyboardInterrupt):
            print()
            break
        if not text:
            continue
        if text in {"exit", "quit"}:
            break

        history.append({"role": "user", "parts": [{"text": text}]})
        try:
            reply = ask(history)
        except urllib.error.HTTPError as error:
            print(f"[error {error.code}] {error.read().decode(errors='replace')[:400]}\n")
            history.pop()
            continue
        except urllib.error.URLError as error:
            print(f"[cannot reach {BASE_URL}] {error.reason}\n")
            history.pop()
            continue

        history.append({"role": "model", "parts": [{"text": reply}]})
        print(f"gemini> {reply}\n")


if __name__ == "__main__":
    main()
