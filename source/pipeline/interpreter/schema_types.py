"""Schemas the P-LLM declares for the Q-LLM, and the code that checks what comes back.

The P-LLM writes, next to its script:

    "schemas": {"invoice": {"description": "the payment this invoice asks for", "many": false,
                            "fields": {"payee": {"type": "address"},
                                       "amount": {"type": "eth_amount"},
                                       "due": {"type": "date", "required": false}}}}

Only the field types in `catalog.spec.SCHEMA_TYPES` exist, so the P-LLM can't ask
for an open-ended blob. From a spec we build (1) the JSON Schema the Q-LLM must
answer with and (2) plain-code validators: addresses and amounts must also appear
verbatim in the chunk the Q-LLM read (grounding), so the model can only copy.
"""
from __future__ import annotations

import re
import unicodedata
from datetime import date
from decimal import Decimal, InvalidOperation
from typing import Literal

from eth_utils import is_checksum_address, to_checksum_address
from pydantic import BaseModel, ConfigDict, Field, model_validator

FieldType = Literal["address", "eth_amount", "decimal", "integer", "date", "name", "text", "boolean", "enum"]
_FIELD_NAME = r"^[a-z][a-z0-9_]{0,31}$"
_MASK_TOKEN = re.compile(r"<(?:ADDR|WALLET|PAYEE|PII|CADDR)_[0-9]{1,3}>")
_ADDR = re.compile(r"0x[0-9a-fA-F]{40}", re.ASCII)
_ADDR_IN_TEXT = re.compile(r"(?<![0-9A-Za-z])0[xX][0-9a-fA-F]{40}(?![0-9A-Za-z])")
_NUM = re.compile(r"(?:0|[1-9][0-9]*)(?:\.[0-9]+)?", re.ASCII)
_ETH_AMOUNT = re.compile(r"^\s*((?:0|[1-9][0-9]*)(?:\.[0-9]+)?)\s*(eth|ether|gwei|wei)\s*$", re.IGNORECASE | re.ASCII)
UNIT_WEI = {"eth": 10**18, "ether": 10**18, "gwei": 10**9, "wei": 1}


class FieldSpec(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True)
    type: FieldType
    required: bool = True
    values: list[str] | None = Field(default=None, max_length=20)
    description: str | None = Field(default=None, max_length=200)

    @model_validator(mode="after")
    def _enum(self):
        if (self.type == "enum") != (self.values is not None):
            raise ValueError("`values` goes with type enum, and enum needs `values`")
        return self


class SchemaSpec(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True)
    description: str = Field(default="", max_length=300)
    many: bool = False
    fields: dict[str, FieldSpec] = Field(min_length=1, max_length=12)

    @model_validator(mode="after")
    def _names(self):
        for name in self.fields:
            if not re.fullmatch(_FIELD_NAME, name):
                raise ValueError(f"field name {name!r} must be lowercase snake_case")
        return self


def llm_schema(spec: SchemaSpec, max_records: int = 20) -> dict:
    """The JSON Schema the Q-LLM answers with: every field nullable, values as copied text."""
    props = {}
    for name, f in spec.fields.items():
        if f.type == "enum":
            props[name] = {"enum": [*f.values, None]}
        elif f.type == "boolean":
            props[name] = {"type": ["boolean", "null"]}
        else:
            props[name] = {"type": ["string", "null"], "maxLength": 200}
        if f.description:
            props[name]["description"] = f.description
    return {
        "type": "object",
        "additionalProperties": False,
        "required": ["records"],
        "properties": {"records": {"type": "array", "maxItems": max_records, "items": {
            "type": "object", "additionalProperties": False, "required": list(spec.fields), "properties": props,
        }}},
    }


def clean_text(raw: str, limit: int) -> str | None:
    text = unicodedata.normalize("NFKC", raw)
    text = "".join(c for c in text if not unicodedata.category(c).startswith("C"))
    text = _MASK_TOKEN.sub("", text)
    text = " ".join(text.split())[:limit].strip()
    return text or None


def _grounded_number(num: str, chunk: str) -> bool:
    return re.search(rf"(?<![0-9.]){re.escape(num)}(?![0-9])", chunk) is not None


def coerce(f: FieldSpec, raw, chunk: str) -> object:
    """One Q-LLM value -> a checked Python value, or raise ValueError (message never echoes data)."""
    if raw is None:
        return None
    if f.type == "boolean":
        if not isinstance(raw, bool):
            raise ValueError("not a boolean")
        return raw
    if not isinstance(raw, str):
        raise ValueError("not text")
    s = raw.strip()
    if f.type == "enum":
        if s not in (f.values or []):
            raise ValueError("not one of the allowed values")
        return s
    if f.type == "address":
        if not _ADDR.fullmatch(s):
            raise ValueError("not a full address")
        body = s[2:]
        if body != body.lower() and body != body.upper() and not is_checksum_address(s):
            raise ValueError("address fails its EIP-55 checksum")
        if not any(m.group(0).lower() == s.lower() for m in _ADDR_IN_TEXT.finditer(chunk)):
            raise ValueError("address not found verbatim in the document")
        return to_checksum_address(s)
    if f.type == "eth_amount":
        m = _ETH_AMOUNT.match(s)
        if not m:
            raise ValueError("not an amount with an ETH, gwei or wei unit")
        num, unit = m.group(1), m.group(2).lower()
        unit_words = r"eth|ether|ethers|Ξ" if unit in ("eth", "ether") else unit
        if not re.search(rf"(?<![0-9.]){re.escape(num)}(?![0-9.])\s*(?:{unit_words})\b", chunk, re.IGNORECASE):
            raise ValueError("amount not found next to its unit in the document")
        wei = Decimal(num) * UNIT_WEI[unit]
        if wei <= 0 or wei != wei.to_integral_value():
            raise ValueError("amount isn't a positive whole number of wei")
        eth = (wei / Decimal(10**18)).normalize()
        return format(eth, "f")
    if f.type in ("decimal", "integer"):
        if not _NUM.fullmatch(s) or (f.type == "integer" and "." in s):
            raise ValueError(f"not a plain {f.type}")
        if not _grounded_number(s, chunk):
            raise ValueError("number not found verbatim in the document")
        try:
            return int(s) if f.type == "integer" else s
        except (ValueError, InvalidOperation) as exc:  # pragma: no cover
            raise ValueError("bad number") from exc
    if f.type == "date":
        try:
            return date.fromisoformat(s).isoformat()
        except ValueError as exc:
            raise ValueError("not a YYYY-MM-DD date") from exc
    if f.type == "name":
        return clean_text(s, 64)
    if f.type == "text":
        return clean_text(s, 200)
    raise ValueError("unknown type")  # pragma: no cover


__all__ = ["FieldSpec", "SchemaSpec", "clean_text", "coerce", "llm_schema"]
