"""Record schemas the Q-LLM may fill. The interpreter owns these, the model does not.

Adding a feature means adding one entry to SCHEMAS. Nothing else in the
extractor changes. Every field is Optional: the model returns null for anything
the chunk does not state, and code decides what counts as complete.
"""
from __future__ import annotations

from dataclasses import dataclass
from typing import Callable, Literal, Optional

from pydantic import BaseModel, ConfigDict, Field

from .validate import (ValidPayment, payment_ambiguous, payment_grounded,
                       payment_key, validate_payment)


class _Strict(BaseModel):
    model_config = ConfigDict(extra="forbid")


class PaymentRecord(_Strict):
    """One payment as stated in a document chunk. All values are raw text."""

    address: Optional[str] = Field(default=None, max_length=120)
    amount: Optional[str] = Field(default=None, max_length=60)
    unit: Optional[Literal["ETH", "gwei", "wei"]] = None
    name: Optional[str] = Field(default=None, max_length=200)


@dataclass(frozen=True)
class SchemaSpec:
    model: type[BaseModel]
    required: tuple[str, ...]                 # fields a chunk must fill to be a candidate
    validate: Callable[[BaseModel], object]   # raises ValueError on bad content
    key: Callable[[object], object]           # identity used to detect conflicts
    ambiguous: Callable[[str], bool]          # chunk text alone is contradictory -> stop
    grounded: Callable[[object, str], bool]   # value was really copied from the chunk
    description: str                          # one line shown to the model


SCHEMAS: dict[str, SchemaSpec] = {
    "payment": SchemaSpec(
        model=PaymentRecord,
        required=("address", "amount", "unit"),
        validate=validate_payment,
        key=payment_key,
        ambiguous=payment_ambiguous,
        grounded=payment_grounded,
        description=(
            "a payment: the recipient's wallet address, the amount, the unit "
            "(ETH, gwei or wei) and the recipient's name"
        ),
    ),
}

__all__ = ["PaymentRecord", "SchemaSpec", "SCHEMAS", "ValidPayment"]
