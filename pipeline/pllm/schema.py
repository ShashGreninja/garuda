
"""Schemas emitted by the P-LLM.

The direct transfer model is the privileged planner's public contract. Legacy
plan models remain below for the existing interpreter while it is migrated.
"""
from __future__ import annotations

import re
from decimal import Decimal, InvalidOperation
from typing import Annotated, Literal, Optional, Union

from pydantic import BaseModel, ConfigDict, Field, field_validator


class _Strict(BaseModel):
    model_config = ConfigDict(extra="forbid")


_ADDRESS = r"^0x[0-9a-fA-F]{40}$"
_AMOUNT = re.compile(r"^(?:0|[1-9]\d*)(?:\.\d+)?$")


class TransferOutput(_Strict):
    """The exact single-transfer payload consumed by the policy engine."""

    payerAddress: str = Field(strict=True, pattern=_ADDRESS)
    payeeAddress: str = Field(strict=True, pattern=_ADDRESS)
    amount: str = Field(strict=True)

    @field_validator("amount")
    @classmethod
    def amount_is_positive_decimal(cls, value: str) -> str:
        if not _AMOUNT.fullmatch(value):
            raise ValueError("amount must be a positive decimal string")

        try:
            if Decimal(value) <= 0:
                raise ValueError("amount must be greater than zero")
        except InvalidOperation as exc:
            raise ValueError("amount must be a valid decimal") from exc

        return value


# ---- legacy argument references ---------------------------------------------
# Retained so the existing interpreter continues to work while it is migrated.

class UserLiteral(_Strict):
    src: Literal["user_literal"]
    value: str = Field(max_length=80)
    unit: Optional[Literal["ETH", "gwei", "wei"]] = None


class ContactRef(_Strict):
    src: Literal["contact"]
    ref: str = Field(max_length=64)


class HandleRef(_Strict):
    src: Literal["handle"]
    ref: str = Field(
        pattern=r"^\$[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)?$"
    )


class RuleRef(_Strict):
    src: Literal["rule"]
    table: str = Field(max_length=64)
    key_field: str = Field(default="role", max_length=32)


Recipient = Annotated[
    Union[ContactRef, UserLiteral, HandleRef], Field(discriminator="src")
]
Amount = Annotated[Union[UserLiteral, RuleRef], Field(discriminator="src")]


# ---- legacy tools ------------------------------------------------------------

class PrepareTransfer(_Strict):
    tool: Literal["prepare_transfer"]
    to: Recipient
    amount: Amount
    token: Literal["ETH"] = "ETH"


class BulkTransfer(_Strict):
    tool: Literal["bulk_transfer"]
    over: HandleRef
    to_field: str = Field(default="address", max_length=32)
    amount: RuleRef
    token: Literal["ETH"] = "ETH"


class AskClarification(_Strict):
    tool: Literal["ask_clarification"]
    question: str = Field(max_length=300)


Step = Annotated[
    Union[PrepareTransfer, BulkTransfer, AskClarification],
    Field(discriminator="tool"),
]


class Plan(_Strict):
    steps: list[Step] = Field(min_length=1, max_length=20)