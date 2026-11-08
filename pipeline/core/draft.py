"""The Draft: what will be proposed to the policy engine, with provenance, flags and a digest."""
from __future__ import annotations

import hashlib
import json
from dataclasses import dataclass, field

from .values import Sourced, Trust, wei_to_eth_str

SEVERITY_ORDER = {"info": 0, "warn": 1, "high": 2, "critical": 3}


@dataclass(frozen=True)
class Flag:
    code: str
    severity: str          # info | warn | high | critical
    message: str
    excerpt: str = ""


@dataclass
class Transfer:
    payee: Sourced         # value: contact name (directory) or EIP-55 address
    amount: Sourced        # value: int wei
    payee_address: str     # always the resolved address, for display and for the legacy format
    payee_name: str = ""   # saved contact name, or the name read from the document (display only)
    flags: list[Flag] = field(default_factory=list)

    @property
    def amount_eth(self) -> str:
        return wei_to_eth_str(int(self.amount.value))

    @property
    def needs_binding(self) -> bool:
        return not self.payee.trusted or not self.amount.trusted


@dataclass
class Excluded:
    description: str
    reason: str
    line: int | None = None


@dataclass
class Draft:
    payer: str                      # wallet name (engine contract)
    payer_address: str
    transfers: list[Transfer]
    flags: list[Flag] = field(default_factory=list)
    excluded: list[Excluded] = field(default_factory=list)
    artifacts: list[str] = field(default_factory=list)   # sha256 of every document used
    request_id: str = ""
    approved_digest: str = ""   # digest the user approved in review (set just before binding)

    @property
    def total_wei(self) -> int:
        return sum(int(t.amount.value) for t in self.transfers)

    @property
    def max_severity(self) -> str:
        sev = [f.severity for f in self.flags] + [f.severity for t in self.transfers for f in t.flags]
        return max(sev, key=SEVERITY_ORDER.get) if sev else "info"

    @property
    def requires_review(self) -> bool:
        """The pipeline's own review is needed when anything came from untrusted content or was flagged.
        A draft built only from typed literals and saved contacts goes straight to the policy engine,
        whose approval screen is the signing approval (no double prompt for the simple case)."""
        return any(t.needs_binding for t in self.transfers) or SEVERITY_ORDER[self.max_severity] >= 1 or bool(self.excluded)

    def canonical(self) -> dict:
        return {
            "payer": self.payer,
            "transfers": [{"payee": str(t.payee.value), "payee_address": t.payee_address,
                           "amount_wei": str(int(t.amount.value)), "payee_trust": t.payee.trust.value,
                           "amount_trust": t.amount.trust.value} for t in self.transfers],
            "artifacts": sorted(self.artifacts),
        }

    @property
    def digest(self) -> str:
        blob = json.dumps(self.canonical(), sort_keys=True, separators=(",", ":")).encode()
        return hashlib.sha256(blob).hexdigest()

    def bind_all(self) -> None:
        """After a successful review: untrusted values become USER_CONFIRMED (never TRUSTED_DIRECTORY)."""
        for t in self.transfers:
            for attr in ("payee", "amount"):
                s: Sourced = getattr(t, attr)
                if s.trust is Trust.UNTRUSTED_DOCUMENT:
                    setattr(t, attr, Sourced(s.value, Trust.USER_CONFIRMED, s.label + " (confirmed by you)",
                                             s.evidence, s.notes))
