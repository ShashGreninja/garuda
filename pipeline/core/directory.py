"""Trusted local data: the user's wallets (payers) and saved contacts (payees).

Source of truth is the policy engine's own store.json (read-only), so the pipeline and
the engine agree on names. A standalone directory.json with the same `payers`/`payees`
shape works too (examples/directory.json). Nothing here is ever shown to a model except
the *names*; addresses stay in code.

Name rules match the engine (input.rs::name): trimmed, lowercased, [a-z0-9 _-], 1..32.
"""
from __future__ import annotations

import json
import os
import re
from dataclasses import dataclass, field
from pathlib import Path

from decimal import Decimal

from .values import to_wei, valid_address

NAME_RE = re.compile(r"^[a-z0-9 _-]{1,32}$")


def norm_name(s: str) -> str:
    return re.sub(r"\s+", " ", s.strip().lower())


def singular(w: str) -> str:
    w = norm_name(w)
    return w[:-1] if len(w) > 3 and w.endswith("s") and not w.endswith("ss") else w


def valid_name(s: str) -> bool:
    return bool(NAME_RE.fullmatch(norm_name(s)))


@dataclass(frozen=True)
class Entry:
    name: str
    address: str   # EIP-55


@dataclass
class Directory:
    payers: dict[str, Entry] = field(default_factory=dict)
    payees: dict[str, Entry] = field(default_factory=dict)
    # Trusted role -> amount in wei, set by the user (idea from branch f0101_pllm: interpreter RuleRef tables).
    # Keys are normalised and singular ("associates" -> "associate").
    role_rates: dict[str, int] = field(default_factory=dict)
    source: str = "empty"

    @classmethod
    def from_dict(cls, data: dict, source: str) -> "Directory":
        d = cls(source=source)
        for key, target in (("payers", d.payers), ("payees", d.payees)):
            for item in data.get(key, []) or []:
                name = norm_name(str(item["name"]))
                if not valid_name(name):
                    raise ValueError(f"{source}: invalid {key[:-1]} name {item['name']!r}")
                target[name] = Entry(name, valid_address(str(item["address"])))
        for role, eth in (data.get("role_rates") or {}).items():
            key = singular(norm_name(str(role)))
            if not valid_name(key):
                raise ValueError(f"{source}: invalid role name {role!r}")
            d.role_rates[key] = to_wei(Decimal(str(eth)), "eth")
        # Engine rule: one name per address and one address per name.
        seen: dict[str, str] = {}
        for e in d.payees.values():
            low = e.address.lower()
            if low in seen and seen[low] != e.name:
                raise ValueError(f"{source}: address {e.address} is saved under two names")
            seen[low] = e.name
        return d

    @classmethod
    def load(cls, path: str | Path | None = None) -> "Directory":
        for candidate in _candidates(path):
            if candidate.is_file():
                return cls.from_dict(json.loads(candidate.read_text(encoding="utf-8")), str(candidate))
        if path:
            raise FileNotFoundError(f"directory file not found: {path}")
        return cls()

    # --- lookups ---------------------------------------------------------
    def payee(self, name: str) -> Entry | None:
        return self.payees.get(norm_name(name))

    def payer(self, name: str) -> Entry | None:
        return self.payers.get(norm_name(name))

    def payee_by_address(self, address: str) -> Entry | None:
        low = address.lower()
        return next((e for e in self.payees.values() if e.address.lower() == low), None)

    def payer_by_address(self, address: str) -> Entry | None:
        low = address.lower()
        return next((e for e in self.payers.values() if e.address.lower() == low), None)


def _candidates(path: str | Path | None) -> list[Path]:
    if path:
        return [Path(path)]
    out = []
    if os.environ.get("PIPELINE_DIRECTORY"):
        out.append(Path(os.environ["PIPELINE_DIRECTORY"]))
    xdg = os.environ.get("XDG_CONFIG_HOME") or str(Path.home() / ".config")
    out.append(Path(xdg) / "policy-engine" / "store.json")
    out.append(Path.home() / ".ethereum_llm" / "directory.json")
    return out
