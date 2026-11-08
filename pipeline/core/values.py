"""Exact value handling and provenance.

* Addresses: 0x + 40 hex, all-lowercase or valid EIP-55 (same rule as the policy engine's input.rs).
* Amounts: Decimal and integer wei only. Never float.
* Provenance: every value that can reach the output carries a Trust label and evidence.
  Trust never escalates by itself: only a user action (binding) or an exact match with
  the trusted directory changes it.
"""
from __future__ import annotations

import re
from dataclasses import dataclass, field
from decimal import Decimal, InvalidOperation
from enum import Enum

from eth_utils import is_checksum_address, to_checksum_address

ADDRESS_RE = re.compile(r"(?<![0-9A-Za-z])0[xX][0-9a-fA-F]{40}(?![0-9A-Za-z])")
# Anything that looks like an attempt at an address but is not a full one (truncated, too long,
# display-shortened). These must never be silently ignored.
NEAR_ADDRESS_RE = re.compile(r"(?<![0-9A-Za-z])0[xX][0-9a-fA-F]*(?:(?:\.{2,3}|…)[0-9a-fA-F]*)?(?![0-9A-Za-z])")

UNITS = {"eth": 18, "ether": 18, "gwei": 9, "wei": 0}
WEI_PER_ETH = 10 ** 18
MAX_UINT256 = 2 ** 256 - 1


class ValueErrorKind(ValueError):
    pass


def valid_address(s: str) -> str:
    """Return the address normalised to EIP-55. Raise on malformed or bad-checksum input."""
    s = s.strip()
    if not re.fullmatch(r"0[xX][0-9a-fA-F]{40}", s):
        raise ValueErrorKind(f"not a full address (0x + 40 hex): {s[:12]}...")
    body = s[2:]
    if body != body.lower() and body != body.upper() and not is_checksum_address("0x" + body):
        raise ValueErrorKind(f"address has an invalid EIP-55 checksum (mistyped?): {s}")
    return to_checksum_address("0x" + body.lower())


def to_wei(amount: Decimal, unit: str) -> int:
    unit = unit.lower()
    if unit not in UNITS:
        raise ValueErrorKind(f"unknown unit {unit!r}")
    wei = amount * (Decimal(10) ** UNITS[unit])
    if wei != wei.to_integral_value():
        raise ValueErrorKind(f"{amount} {unit} is not a whole number of wei")
    wei_int = int(wei)
    if wei_int <= 0:
        raise ValueErrorKind("amount must be more than zero")
    if wei_int > MAX_UINT256:
        raise ValueErrorKind("amount is too large")
    return wei_int


def wei_to_eth_str(wei: int) -> str:
    """Exact decimal ETH string, no trailing zeros, no exponent: the engine's amount format."""
    whole, frac = divmod(wei, WEI_PER_ETH)
    frac_s = f"{frac:018d}".rstrip("0")
    return f"{whole}.{frac_s}" if frac_s else str(whole)


def parse_decimal(text: str) -> Decimal:
    t = text.strip().replace("_", "")
    if not re.fullmatch(r"(?:\d+(?:\.\d+)?|\.\d+)", t):
        raise ValueErrorKind(f"not a plain decimal number: {text!r}")
    try:
        return Decimal(t)
    except InvalidOperation as exc:  # pragma: no cover - regex already guards
        raise ValueErrorKind(f"not a number: {text!r}") from exc


class Trust(str, Enum):
    """Where a value came from. Ordered from most to least trusted."""

    USER_TYPED = "user_typed"            # literal the user typed in the prompt
    TRUSTED_DIRECTORY = "directory"      # resolved from the local payer/payee list
    USER_CONFIRMED = "user_confirmed"    # was untrusted, the user explicitly bound it in review
    UNTRUSTED_DOCUMENT = "document"      # extracted from a file, web page or paste

    @property
    def trusted(self) -> bool:
        return self is not Trust.UNTRUSTED_DOCUMENT


@dataclass(frozen=True)
class Evidence:
    """Where exactly a document value was seen. Shown in review next to the value."""

    artifact_sha256: str
    source: str            # file name / URL / paste handle
    page: int | None
    line: int | None
    excerpt: str           # the visible line, truncated, for the reviewer
    extractor: str         # "table", "qllm", "ocr", "text"


@dataclass(frozen=True)
class Sourced:
    """A value plus its provenance. The compiler only ever emits Sourced values."""

    value: object
    trust: Trust
    label: str                              # human-readable origin, e.g. "typed in your request"
    evidence: Evidence | None = None
    notes: tuple[str, ...] = field(default=())

    @property
    def trusted(self) -> bool:
        return self.trust.trusted
