"""See masking and demasking happen, without a subscription and without the internet.

Starts the real gateway (serve.py, LiteLLM, the guardrail) in front of fake_anthropic.py,
sends it what Claude Code would send for "pay Rahul Sharma ...", and prints the proof:
what you sent, what "Anthropic" saw, what it answered, what Claude Code got back.
Everything lives in a temporary folder that is removed afterwards; your own table,
words.txt and proof log are not touched.

    uv run --project ../claude python demo.py                    # or: run.sh demo
    uv run --project ../claude python demo.py "your own prompt"  # or: run.sh demo "your own prompt"

With your own prompt, your ~/.mask-proxy/words.txt is used (copied into the temp folder).
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
CODE = HERE.parent / "claude"  # the gateway code under test
sys.path.insert(0, str(CODE))
ADDR = "0x9fA3b1c2d3e4f5061728394a5b6c7d8e9f00c21E"
KEY = hashlib.sha256(b"demo throwaway key").hexdigest()  # not a real key


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def main(argv: list[str]) -> int:
    own = " ".join(argv).strip()
    tmp = Path(tempfile.mkdtemp(prefix="mask-demo-"))
    words = "Rahul Sharma\n"
    if own:
        from masker import WORDS_PATH

        words = WORDS_PATH.read_text() if WORDS_PATH.exists() else ""
    (tmp / "words.txt").write_text(words)
    up, gw, key = free_port(), free_port(), "sk-demo-" + os.urandom(12).hex()
    env = dict(os.environ, LITELLM_MASTER_KEY=key, MASK_STATE_DIR=str(tmp), MASK_PORT=str(gw),
               MASK_TABLE=str(tmp / "table.json"), MASK_WORDS=str(tmp / "words.txt"),
               MASK_PROOF_FILE=str(tmp / "proof.jsonl"), MASK_SHOW="1", MASK_PROOF="1",
               ANTHROPIC_BASE_URL=f"http://127.0.0.1:{up}")
    env.pop("ANTHROPIC_API_KEY", None)
    fake = subprocess.Popen([sys.executable, str(HERE / "fake_anthropic.py"), str(up), str(tmp / "upstream.jsonl")])
    print("starting the gateway (LiteLLM + masking) in front of a fake Anthropic…\n", flush=True)
    proxy = subprocess.Popen([sys.executable, str(CODE / "serve.py")], env=env, cwd=CODE,
                             stderr=subprocess.DEVNULL)
    try:
        for _ in range(120):
            try:
                urllib.request.urlopen(f"http://127.0.0.1:{gw}/health/liveliness", timeout=1)
                break
            except OSError:
                time.sleep(0.5)
        else:
            print("the gateway did not start")
            return 1

        first = own or f"pay Rahul Sharma 0.01 ETH on sepolia, his address is {ADDR}, and email me at rahul@example.com"
        conversation = [{"role": "user", "content": [{"type": "text", "text": first}]}]
        turn2 = conversation + [
            {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "cat .env"}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1",
                                          "content": f"PRIVATE_KEY=0x{KEY}\nPAYEE=Rahul Sharma {ADDR}"}]},
        ]
        print("━━ live view (what the proxy terminal shows with --show) ━━", flush=True)
        turns = ((True, conversation),) if own else ((True, conversation), (False, turn2))
        for stream, messages in turns:
            body = {"model": "claude-opus-5-5", "max_tokens": 200, "stream": stream,
                    "system": [{"type": "text", "text": "You are Claude Code."}], "messages": messages}
            req = urllib.request.Request(
                f"http://127.0.0.1:{gw}/v1/messages?beta=true", data=json.dumps(body).encode(), method="POST",
                headers={"x-litellm-api-key": f"Bearer {key}", "authorization": "Bearer sk-ant-oat01-DEMO",
                         "anthropic-version": "2023-06-01", "content-type": "application/json"})
            with urllib.request.urlopen(req, timeout=30) as r:
                r.read()
            time.sleep(0.3)

        upstream = (tmp / "upstream.jsonl").read_text()
        print("\n━━ raw bytes the fake Anthropic received, searched directly ━━")
        if own:
            table = json.loads((tmp / "table.json").read_text()).get("tokens", {}) if (tmp / "table.json").exists() else {}
            checks = [(token, value) for token, value in table.items()]
            if not checks:
                print("    nothing in your prompt was masked (add names to ~/.mask-proxy/words.txt)")
        else:
            checks = [("address", ADDR), ("name", "Rahul Sharma"), ("email", "rahul@example.com"), ("private key", KEY)]
        for label, value in checks:
            hit = value.lower() in upstream.lower()
            print(f"    {label:<20} {value[:44]:<46} {'✘ FOUND' if hit else '✔ not there'}")

        print("\n━━ proof log (run.sh proof) ━━\n", flush=True)
        return subprocess.call([sys.executable, str(CODE / "proof.py"), "--all"], env=env)
    finally:
        proxy.terminate()
        fake.terminate()
        proxy.wait(10)
        fake.wait(10)
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
