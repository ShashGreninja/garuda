"""Shared throwaway values and fixtures for the mask proxy tests. Nothing here is a real secret."""

from __future__ import annotations

import hashlib
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent  # this folder: tests and test scripts
CODE = HERE.parent / "claude"  # the gateway code under test
sys.path.insert(0, str(CODE))
sys.path.insert(0, str(HERE))

ADDR = "0x9fA3b1c2d3e4f5061728394a5b6c7d8e9f00c21E"
TX = "0x" + "cd" * 32
KEY = hashlib.sha256(b"mask-proxy throwaway test key").hexdigest()  # not a real key
SEED = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"


def sse(name, payload):
    return f"event: {name}\ndata: {json.dumps(payload)}\n\n".encode()
