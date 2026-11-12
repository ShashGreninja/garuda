"""A stand-in for the policy-engine binary, for tests only.

Supports `payer list`, `payee list` and `run <file> --network <net>`. For run it
checks the payload against the `pay` intent of docs/PIPELINE-OUTPUT.md (the same
JSON Schema the pipeline uses, plus equal list lengths), so it rejects what the
real engine rejects, the retired {payer, payee, amount} shape included (BUG-025).
It appends {"argv", "payload"} as one JSON line to the file named by
FAKE_ENGINE_LOG, and exits with FAKE_ENGINE_EXIT (default 0).
"""
import json
import os
import sys
from pathlib import Path

SCHEMA = Path(__file__).resolve().parents[3] / "schemas" / "engine" / "request.schema.json"


def valid(payload) -> bool:
    import jsonschema

    schema = json.loads(SCHEMA.read_text(encoding="utf-8"))
    try:
        jsonschema.validate(payload, schema)
    except jsonschema.ValidationError:
        return False
    return len(payload["payees"]) == len(payload["amounts"])


def main(argv: list[str]) -> int:
    args = argv[1:]
    if args[:2] == ["--store", args[1] if len(args) > 1 else ""]:
        args = args[2:]
    if args == ["payer", "list"]:
        print(f"{'savings':<16} 0x1111111111111111111111111111111111111111  keystore: demo")
        return 0
    if args == ["payee", "list"]:
        print(f"{'name':<16} {'address':<42}  {'per-tx cap':>14}  {'weekly cap':>14}")
        print(f"{'alice':<16} 0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359  {'1 ETH':>14}  {'-':>14}")
        return 0
    if len(args) == 4 and args[0] == "run" and args[2] == "--network":
        with open(args[1], encoding="utf-8") as f:
            payload = json.load(f)
        if not valid(payload):
            print("error: missing or invalid intent", file=sys.stderr)
            return 3
        with open(os.environ["FAKE_ENGINE_LOG"], "a", encoding="utf-8") as log:
            log.write(json.dumps({"argv": args, "payload": payload}) + "\n")
        return int(os.environ.get("FAKE_ENGINE_EXIT", "0"))
    return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
