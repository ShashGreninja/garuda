"""Load JSON Schemas from `schemas/` and validate data against them."""
from __future__ import annotations

import copy
import json
from functools import lru_cache
from pathlib import Path

from jsonschema import Draft202012Validator

from .paths import REPO_ROOT, SCHEMAS_DIR


def _resolve(name: str) -> Path:
    """Accept 'core/route.llm.json' or 'schemas/core/route.llm.json'."""
    rel = name[len("schemas/"):] if name.startswith("schemas/") else name
    path = (SCHEMAS_DIR / rel).resolve()
    if SCHEMAS_DIR.resolve() not in path.parents:
        raise ValueError(f"schema path escapes schemas/: {name}")
    return path


@lru_cache(maxsize=None)
def _load(name: str) -> str:
    return _resolve(name).read_text(encoding="utf-8")


def load(name: str) -> dict:
    """A fresh copy of the schema, safe to modify (e.g. to set maxItems)."""
    schema = json.loads(_load(name))
    Draft202012Validator.check_schema(schema)
    return schema


def errors(schema: dict, data: object) -> list[str]:
    """Human-readable validation errors, empty when the data is valid.

    Messages name the failing path and rule but never echo the value, so they
    are safe to log or show.
    """
    out = []
    for err in sorted(Draft202012Validator(schema).iter_errors(data), key=lambda e: list(e.path)):
        where = "/".join(str(p) for p in err.path) or "(root)"
        out.append(f"{where}: fails '{err.validator}'")
    return out


def is_valid(schema: dict, data: object) -> bool:
    return not errors(schema, data)


def with_max_items(schema: dict, prop: str, n: int) -> dict:
    s = copy.deepcopy(schema)
    s["properties"][prop]["maxItems"] = n
    return s


def with_enum_items(schema: dict, prop: str, values: list[str]) -> dict:
    s = copy.deepcopy(schema)
    s["properties"][prop]["items"] = {"enum": list(values)}
    return s


def all_schema_files() -> list[Path]:
    return sorted(SCHEMAS_DIR.rglob("*.json"))


def relative(path: Path) -> str:
    return path.resolve().relative_to(REPO_ROOT).as_posix()
