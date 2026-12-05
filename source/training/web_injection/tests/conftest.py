"""The training tests need the training extras (pipeline D120): `uv sync --extra cpu --extra webdata`.

The wallet's own install (`uv sync`) has no PyTorch or transformers, so without them
`test_training.py` isn't collected and a note says why. With TEST_REQUIRE_TOOLS=1 (CI, reference/TESTING.md)
it is always collected, so a missing extra fails the run instead of hiding the tests."""
from __future__ import annotations

import os
import sys
from importlib.util import find_spec

NEEDS = ("torch", "transformers")
MISSING = [m for m in NEEDS if find_spec(m) is None]

collect_ignore = []
if MISSING and os.environ.get("TEST_REQUIRE_TOOLS") != "1":
    collect_ignore.append("test_training.py")
    print(f"training/web_injection/tests: test_training.py not collected, {', '.join(MISSING)} not installed "
          "(uv sync --extra cpu --extra webdata)", file=sys.stderr)
