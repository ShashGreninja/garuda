"""Pull one JSON object out of model text.

Models without native structured output often wrap JSON in prose or Markdown
fences. This finds the first balanced top-level object and parses it. It never
evaluates anything.
"""
from __future__ import annotations

import json


def extract_object(text: str) -> dict | None:
    if not isinstance(text, str):
        return None
    start = text.find("{")
    while start != -1:
        depth, in_str, esc = 0, False, False
        for i in range(start, len(text)):
            c = text[i]
            if in_str:
                if esc:
                    esc = False
                elif c == "\\":
                    esc = True
                elif c == '"':
                    in_str = False
            elif c == '"':
                in_str = True
            elif c == "{":
                depth += 1
            elif c == "}":
                depth -= 1
                if depth == 0:
                    try:
                        obj = json.loads(text[start:i + 1])
                    except (json.JSONDecodeError, RecursionError):  # I59: nesting too deep for json
                        break
                    return obj if isinstance(obj, dict) else None
        start = text.find("{", start + 1)
    return None
