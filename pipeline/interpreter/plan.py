"""The plan the interpreter executes.

A superset of the older pllm.schema plan: it adds `extract_record` (the only
step that calls the Q-LLM) and lets a transfer take its amount from a record.
Document text never appears in a plan. A plan names a document ("$pdf") and a
schema ("payment"); the interpreter does the rest.
"""
from __future__ import annotations

from typing import Annotated, Literal, Union

from pydantic import BaseModel, ConfigDict, Field

from ..pllm.schema import (AskClarification, BulkTransfer, HandleRef, Recipient,
                           RuleRef, UserLiteral)


class _Strict(BaseModel):
    model_config = ConfigDict(extra="forbid")


class ExtractRecord(_Strict):
    """Read a named document with the Q-LLM into handle `into` (e.g. "r1")."""

    tool: Literal["extract_record"]
    source: str = Field(pattern=r"^\$[A-Za-z_][A-Za-z0-9_]*$")   # "$pdf"
    schema_name: Literal["payment"]
    into: str = Field(pattern=r"^r[0-9]{1,3}$")


Amount = Annotated[Union[UserLiteral, RuleRef, HandleRef], Field(discriminator="src")]


class PrepareTransfer(_Strict):
    tool: Literal["prepare_transfer"]
    to: Recipient
    amount: Amount
    token: Literal["ETH"] = "ETH"


Step = Annotated[
    Union[ExtractRecord, PrepareTransfer, BulkTransfer, AskClarification],
    Field(discriminator="tool"),
]


class Plan(_Strict):
    steps: list[Step] = Field(min_length=1, max_length=20)
