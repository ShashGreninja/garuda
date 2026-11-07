"""Plain-code validation of Q-LLM output. A valid shape is not a true value.

Everything here is deterministic and LLM-free. It checks structure only; limits
and policy belong to the policy engine.
"""
from __future__ import annotations

import re
import unicodedata
from dataclasses import dataclass
from decimal import Decimal, InvalidOperation
from typing import Optional

from .eth_address import has_checksum_casing, to_checksum_address

_ADDRESS = re.compile(r"0x[0-9a-fA-F]{40}", re.ASCII)
_AMOUNT = re.compile(r"(?:0|[1-9][0-9]*)(?:\.[0-9]+)?", re.ASCII)
_UNIT_WEI = {"wei": 1, "gwei": 10**9, "ETH": 10**18}
NAME_MAX = 64


class ValidationFailure(ValueError):
    """The extracted content is unusable. The message is safe to show the user."""


@dataclass(frozen=True)
class ValidPayment:
    address: str                  # EIP-55 form
    amount: str                   # exactly as the document wrote it, already checked
    unit: str                     # "ETH" | "gwei" | "wei"
    name: Optional[str]           # display text only; render it HTML-escaped
    amount_wei: int
    notes: tuple[str, ...] = ()   # e.g. "address had no checksum casing"


def _clean_name(raw: Optional[str]) -> Optional[str]:
    if raw is None:
        return None
    text = unicodedata.normalize("NFKC", raw)
    text = "".join(
        " " if unicodedata.category(c) in ("Zs", "Zl", "Zp") else c
        for c in text
        if not unicodedata.category(c).startswith("C") or c in "\t\n"
    )
    text = " ".join(text.split())[:NAME_MAX].strip()
    return text or None


def validate_payment(rec) -> ValidPayment:
    notes: list[str] = []

    address = (rec.address or "").strip()
    if not _ADDRESS.fullmatch(address):
        raise ValidationFailure("address is not a plain 0x + 40 hex digits value")
    if has_checksum_casing(address) and to_checksum_address(address) != address:
        raise ValidationFailure("address fails its EIP-55 checksum (possible typo or tampering)")
    if not has_checksum_casing(address):
        notes.append("address has no checksum casing, so a typo could not be detected")
    address = to_checksum_address(address)

    amount = (rec.amount or "").strip()
    if not _AMOUNT.fullmatch(amount):
        raise ValidationFailure("amount is not a plain positive decimal like 0.5")
    try:
        value = Decimal(amount)
    except InvalidOperation as exc:  # pragma: no cover - regex already guards
        raise ValidationFailure("amount does not parse") from exc
    if value <= 0:
        raise ValidationFailure("amount must be greater than zero")

    if rec.unit not in _UNIT_WEI:
        raise ValidationFailure("unit must be ETH, gwei or wei")
    wei = value * _UNIT_WEI[rec.unit]
    if wei != wei.to_integral_value():
        raise ValidationFailure("amount is not a whole number of wei")

    return ValidPayment(
        address=address,
        amount=amount,
        unit=rec.unit,
        name=_clean_name(rec.name),
        amount_wei=int(wei),
        notes=tuple(notes),
    )


_ANY_ADDRESS = re.compile(r"0x[0-9a-fA-F]{40}", re.ASCII)


def payment_ambiguous(text: str) -> bool:
    """A chunk naming several different addresses cannot be read as one payment.

    The model fills a single flat record, so it would silently pick one. Fail
    closed instead. (Trade-off: an invoice that also lists the payer's address
    stops here and needs a human; the policy is deliberate.)
    """
    return len({a.lower() for a in _ANY_ADDRESS.findall(text)}) > 1


def payment_grounded(p: ValidPayment, text: str) -> bool:
    """The model may only copy: address and amount must appear verbatim in the chunk."""
    return p.address.lower() in text.lower() and p.amount in text


def payment_key(p: ValidPayment) -> tuple[str, int]:
    """Two chunks agree when they name the same address and the same wei amount."""
    return (p.address.lower(), p.amount_wei)
