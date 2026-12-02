"""Try the masking on your own prompts. Offline: nothing is sent anywhere.

    uv run --project ../claude python try.py                       # type prompts, one per line; Ctrl+D to stop
    uv run --project ../claude python try.py "pay rahul 0.01 to 0x..."
    echo "..." | uv run --project ../claude python try.py -        # a whole text (a file, a paste) from stdin

For each prompt it shows what Anthropic would receive, what was redacted for good, and
that a reply using the placeholders comes back with your real values. It reads your
~/.mask-proxy/words.txt but uses a throwaway copy of the table, so trying things never
adds to your real one.
"""

from __future__ import annotations

import os
import re
import shutil
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
CODE = HERE.parent / "claude"  # the gateway code under test
sys.path.insert(0, str(CODE))

import proof  # noqa: E402
from masker import TABLE_PATH, WORDS_PATH, Masker, Table, Words  # noqa: E402


# Key codes a terminal can leave in a line (arrow keys, Option+Delete) and other control
# characters: printed back, the terminal acts on them and the text looks doubled.
KEY_CODES = re.compile(r"\x1b(?:\[[0-9;?]*[ -/]*[@-~]|O.|.)?|[\x00-\x08\x0b-\x1f\x7f]")


def check(m: Masker, prompt: str) -> bool:
    cleaned = KEY_CODES.sub("", prompt)
    if cleaned != prompt:
        print(proof.dim("(removed terminal key codes from your line, e.g. from arrow keys)"))
        prompt = cleaned
    body = {"messages": [{"role": "user", "content": prompt}]}
    stats = m.mask_request(body)
    sent = body["messages"][0]["content"]
    pairs = m.tokens_in(sent)
    values = [v for _, v in pairs]

    print(proof.bold("You typed"))
    print(proof.indent(proof.highlight(prompt, values)))
    print(proof.bold("Anthropic would get"))
    print(proof.indent(proof.highlight(sent, values)))
    for token, value in pairs:
        print(f"    {proof.real(proof.short(value, 50))}  ⇒  {proof.mark(token)}")
    for what in sorted(set(stats["secrets"])):
        print("    " + proof.red(f"■ a {what}: redacted for good, not sent, cannot come back"))
    if not pairs and not stats["secrets"]:
        print("    " + proof.dim("nothing found to mask (add names to words.txt to mask them)"))

    leaked = m.leaks(sent)
    back = m.table.restore(sent)  # a reply that repeats the placeholders, restored
    left = [t for t, _ in m.tokens_in(back)]
    print(proof.bold("A reply using the placeholders comes back as"))
    print(proof.indent(proof.highlight(back, values)))
    ok = not leaked and not left
    print("    " + (proof.green("✔ no private value in what would be sent; ✔ every placeholder restored") if ok
                    else proof.red(f"✘ leaked: {leaked}  not restored: {left}")))
    print()
    return ok


def main(argv: list[str]) -> int:
    tmp = Path(tempfile.mkdtemp(prefix="mask-try-"))
    try:
        if TABLE_PATH.exists():
            shutil.copy(TABLE_PATH, tmp / "table.json")
        os.environ["MASK_NOTE"] = "0"
        m = Masker(table=Table(tmp / "table.json"), words=Words(WORDS_PATH))
        print(proof.dim(f"private words from {WORDS_PATH}"
                        f"{'' if WORDS_PATH.exists() else ' (none yet: one name per line there)'}; "
                        "nothing is sent anywhere\n"))
        if argv and argv[0] == "-":
            return 0 if check(m, sys.stdin.read()) else 1
        if argv:
            return 0 if check(m, " ".join(argv)) else 1
        try:
            import readline  # noqa: F401  (arrow keys, editing and history at the prompt)
        except ImportError:
            pass
        ok = True
        while True:
            try:
                line = input(proof.bold("prompt> "))
            except (EOFError, KeyboardInterrupt):
                print()
                return 0 if ok else 1
            if line.strip():
                ok = check(m, line) and ok
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
