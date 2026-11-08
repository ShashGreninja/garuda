"""Capture every address and amount in the user's typed prompt and replace it with an opaque ref.

The P-LLM sees "send AMT_1 to ADDR_1", never the literal. It can only *point at* refs,
so it cannot invent, alter, round or swap a value: the compiler maps refs back to the
exact text the user typed. This also keeps wallet addresses out of model inputs.

Decisions:
* Amounts need an explicit unit (ETH/ether/gwei/wei) to become AMT refs. A bare number
  becomes NUM_n: the planner may notice it, but a NUM ref can never become an amount,
  so "pay vinay 5" asks which unit instead of guessing.
* Spelled-out numbers ("one eth") are not masked and therefore cannot become amounts.
* Truncated / display-shortened addresses ("0x12ab…9f") and ENS names are rejected
  with a clear message rather than ignored.
* Users cannot type the ref syntax themselves (prevents ref spoofing).
"""
from __future__ import annotations

import re
from dataclasses import dataclass, field
from decimal import Decimal

from ..errors import NeedsClarification, Rejected
from .values import ADDRESS_RE, NEAR_ADDRESS_RE, ValueErrorKind, parse_decimal, to_wei, valid_address

_NUM = r"(?:\d{1,30}(?:[.,]\d{1,30})?|\.\d{1,30})"
_UNIT = r"(?:eth|ether|gwei|wei|Ξ)"
AMOUNT_RE = re.compile(rf"(?i)(?<![\w.])(?P<num>{_NUM})\s*(?P<unit>{_UNIT})(?![a-z])|(?<![\w.])(?P<unit2>eth|Ξ)\s*(?P<num2>{_NUM})(?![\w.])")
BARE_NUM_RE = re.compile(r"(?<![\w.$#@])\d+(?:\.\d+)?(?![\w.])")
ENS_RE = re.compile(r"(?i)\b[a-z0-9-]{1,63}\.eth\b")
RESERVED_RE = re.compile(r"(?i)\b(ADDR|AMT|NUM)_\d+\b|\$doc\d*|@A\d+|#N\d+")


@dataclass(frozen=True)
class AddressLiteral:
    ref: str
    raw: str
    address: str          # EIP-55 normalised


@dataclass(frozen=True)
class AmountLiteral:
    ref: str
    raw: str
    number: Decimal
    unit: str             # eth | gwei | wei
    wei: int


@dataclass
class MaskedPrompt:
    original: str
    masked: str
    addresses: dict[str, AddressLiteral] = field(default_factory=dict)
    amounts: dict[str, AmountLiteral] = field(default_factory=dict)
    numbers: dict[str, str] = field(default_factory=dict)


def mask_prompt(text: str) -> MaskedPrompt:
    if RESERVED_RE.search(text):
        raise Rejected("Your message contains reserved placeholder syntax (ADDR_1, AMT_1, $doc...). Remove it and retry.",
                       code="reserved_syntax")
    if ENS_RE.search(text):
        raise NeedsClarification("ENS names (like alice.eth) are not supported: the policy engine only accepts saved "
                                 "contact names or full 0x addresses. Use one of those.", code="ens_unsupported")
    if re.search(r"\d[eE][+-]?\d", text):  # fix F14 (red-team): "1e2 ETH" reached the planner as a literal
        raise NeedsClarification("Write amounts as plain decimals (for example 100 ETH or 0.05 ETH), "
                                 "not in exponent notation.", code="exponent_amount")
    mp = MaskedPrompt(original=text, masked=text)

    # Addresses first (they contain digits that would otherwise look like numbers).
    seen_addr: dict[str, str] = {}

    def addr_sub(m: re.Match) -> str:
        raw = m.group(0)
        try:
            norm = valid_address(raw)
        except ValueErrorKind as exc:
            raise NeedsClarification(f"{exc}. Check the address and type it again.", code="bad_address") from exc
        if norm in seen_addr:
            return seen_addr[norm]
        ref = f"ADDR_{len(mp.addresses) + 1}"
        mp.addresses[ref] = AddressLiteral(ref, raw, norm)
        seen_addr[norm] = ref
        return ref

    masked = ADDRESS_RE.sub(addr_sub, mp.masked)
    near = NEAR_ADDRESS_RE.search(masked)
    if near:
        raise NeedsClarification(f"'{near.group(0)}' looks like an incomplete or shortened address. "
                                 "Give the full 42-character address.", code="bad_address")

    def amt_sub(m: re.Match) -> str:
        num = m.group("num") or m.group("num2")
        unit = (m.group("unit") or m.group("unit2")).lower()
        unit = "eth" if unit in ("ether", "Ξ") else unit
        if "," in num:
            raise NeedsClarification(f"'{num}' is ambiguous (comma). Use a dot for decimals, for example 0.05 ETH.",
                                     code="ambiguous_amount")
        try:
            number = parse_decimal(num)
            wei = to_wei(number, unit)
        except ValueErrorKind as exc:
            raise NeedsClarification(f"Amount '{m.group(0).strip()}': {exc}.", code="bad_amount") from exc
        ref = f"AMT_{len(mp.amounts) + 1}"
        mp.amounts[ref] = AmountLiteral(ref, m.group(0).strip(), number, unit, wei)
        return f"{ref}"

    masked = AMOUNT_RE.sub(amt_sub, masked)

    def num_sub(m: re.Match) -> str:
        ref = f"NUM_{len(mp.numbers) + 1}"
        mp.numbers[ref] = m.group(0)
        return ref

    # Leave ref digits alone: only digits not already part of a ref token.
    masked = re.sub(r"(?<![A-Z]_)" + BARE_NUM_RE.pattern, num_sub, masked)
    mp.masked = masked
    return mp
