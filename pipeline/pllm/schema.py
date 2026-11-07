"""Plan schema the P-LLM must emit. Pure data: nothing here executes anything.

Every argument is a *reference* with an explicit source, so the interpreter can
attach provenance. The P-LLM never writes an address it did not get from the
user's own prompt.
"""
from __future__ import annotations

from typing import Annotated, Literal, Optional, Union

from pydantic import BaseModel, ConfigDict, Field


class _Strict(BaseModel):
    model_config = ConfigDict(extra="forbid")


# ---- argument references ---------------------------------------------------
class UserLiteral(_Strict):
    src: Literal["user_literal"]
    value: str = Field(max_length=80)           # copied verbatim from the prompt
    unit: Optional[Literal["ETH", "gwei", "wei"]] = None


class ContactRef(_Strict):
    src: Literal["contact"]
    ref: str = Field(max_length=64)             # a contact *name*, never an address


class HandleRef(_Strict):
    src: Literal["handle"]
    ref: str = Field(pattern=r"^\$[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)?$")


class RuleRef(_Strict):
    src: Literal["rule"]
    table: str = Field(max_length=64)           # e.g. "role_limits"
    key_field: str = Field(default="role", max_length=32)


Recipient = Annotated[
    Union[ContactRef, UserLiteral, HandleRef], Field(discriminator="src")
]
Amount = Annotated[Union[UserLiteral, RuleRef], Field(discriminator="src")]


# ---- tools -----------------------------------------------------------------
class PrepareTransfer(_Strict):
    tool: Literal["prepare_transfer"]
    to: Recipient
    amount: Amount
    token: Literal["ETH"] = "ETH"


class BulkTransfer(_Strict):
    """Pay every record in a Q-LLM list handle; amount comes from a local rule."""
    tool: Literal["bulk_transfer"]
    over: HandleRef                              # e.g. $employees
    to_field: str = Field(default="address", max_length=32)
    amount: RuleRef
    token: Literal["ETH"] = "ETH"


class AskClarification(_Strict):
    tool: Literal["ask_clarification"]
    question: str = Field(max_length=300)


Step = Annotated[
    Union[PrepareTransfer, BulkTransfer, AskClarification], Field(discriminator="tool")
]


class Plan(_Strict):
    steps: list[Step] = Field(min_length=1, max_length=20)
