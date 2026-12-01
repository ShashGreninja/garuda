#!/usr/bin/env python3
"""Start the local test stack with fresh in-memory server seeds, never wallet keys."""
import os
import secrets
import sys


def main():
    if len(sys.argv) != 2:
        raise SystemExit("usage: test_seeds.py START_SCRIPT")
    env = os.environ.copy()
    # 31 bytes fit the field used by the test server. Values are never printed,
    # passed in argv, or saved. Child processes inherit them only for this run.
    env["ZKAPI_STATE_SEED"] = "0x" + secrets.token_hex(31)
    env["ZKAPI_CLEAR_SEED"] = "0x" + secrets.token_hex(31)
    env["ZKAPI_TEST_EPHEMERAL_SEEDS"] = "1"
    os.execve("/bin/bash", ["bash", sys.argv[1]], env)


if __name__ == "__main__":
    main()
