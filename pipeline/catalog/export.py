"""Write pipeline-outputs/schema/<intent>.schema.json from the pydantic models.

    uv run python -m pipeline.catalog.export          # write
    uv run python -m pipeline.catalog.export --check  # exit 1 if a file would change

Generated files are committed (PIPELINE-OUTPUT section 5); the contract test
fails when they are stale.
"""
from __future__ import annotations

import json
import sys

from ..core.paths import REPO_ROOT
from .intents import json_schemas

SCHEMA_DIR = REPO_ROOT / "pipeline-outputs" / "schema"


def rendered() -> dict[str, str]:
    return {f"{name}.schema.json": json.dumps(schema, indent=2, sort_keys=True) + "\n"
            for name, schema in json_schemas().items()}


def main(argv: list[str]) -> int:
    files = rendered()
    if "--check" in argv:
        stale = [n for n, text in files.items()
                 if not (SCHEMA_DIR / n).is_file() or (SCHEMA_DIR / n).read_text(encoding="utf-8") != text]
        stale += [p.name for p in SCHEMA_DIR.glob("*.schema.json") if p.name not in files]
        for n in stale:
            print(f"stale: pipeline-outputs/schema/{n}")
        return 1 if stale else 0
    SCHEMA_DIR.mkdir(parents=True, exist_ok=True)
    for p in SCHEMA_DIR.glob("*.schema.json"):
        if p.name not in files:
            p.unlink()   # an intent that is gone (config, D135)
    for n, text in files.items():
        (SCHEMA_DIR / n).write_text(text, encoding="utf-8")
    print(f"wrote {len(files)} schemas to pipeline-outputs/schema/")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
