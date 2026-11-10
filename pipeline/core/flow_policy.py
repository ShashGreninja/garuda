"""CaMeL data-flow check: may an argument hold an untrusted value?

The rule for each argument comes from the utility's manifest
(`untrusted_allowed`), not from the utility's code, so a utility can't quietly
widen what it accepts. Arguments missing from the manifest default to "never".
"""
from __future__ import annotations

from .errors import PipelineError
from .provenance import Prov, Value


def check(manifest: dict, args: dict[str, Value]) -> list[str]:
    """Raise E_FLOW_BLOCKED on a violation; return warnings for 'flagged' values."""
    rules = manifest.get("untrusted_allowed", {})
    warnings: list[str] = []
    for arg, value in args.items():
        if not isinstance(value, Value) or value.prov is not Prov.UNTRUSTED:
            continue
        rule = rules.get(arg, "never")
        if rule == "never":
            raise PipelineError("E_FLOW_BLOCKED", source=value.source, arg=arg)
        if rule == "user_pick" and not value.picked:
            raise PipelineError("E_FLOW_BLOCKED", source=value.source, arg=arg)
        warnings.append(f"'{arg}' comes from {value.source} (untrusted)")
        if value.tainted:
            warnings.append(f"{value.source} contained hidden characters or lines that could not be verified; "
                            "treat it with suspicion")
    return list(dict.fromkeys(warnings))   # same source for several args: say it once
