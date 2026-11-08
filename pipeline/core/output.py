"""Policy-engine input files. The only interface to the engine (docs/PIPELINE-OUTPUT.md on docs_pipeline_output).

Formats:
  engine  (default) {"payer": wallet-name, "payee": contact-name | 0x-address, "amount": "0.05"}
          = the engine's Live contract (input.rs, deny_unknown_fields).
  intent  {"intent": "pay", ...engine fields}  = the Proposed tagged format (PIPELINE-OUTPUT.md section 2).
  legacy  {"payerAddress", "payeeAddress", "amount"} = the old shape in output.json. The engine
          rejects it (ISSUES.md I1); kept only for teams still consuming it.

One file holds one payment (PIPELINE-OUTPUT.md rule 7). A batch is written as N files plus a
manifest carrying the batch digest the user approved. Files are created exclusively (never
overwrite a previous reviewed export). Models never write these files; pydantic models do.
"""
from __future__ import annotations

import json
import re
from decimal import Decimal
from pathlib import Path
from typing import Literal

from pydantic import BaseModel, ConfigDict, Field, field_validator

from .directory import NAME_RE
from .draft import Draft

_AMOUNT = re.compile(r"^(?:0|[1-9]\d*)(?:\.\d{1,18})?$")
_ADDR = re.compile(r"^0x[0-9a-fA-F]{40}$")


class _Strict(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    @field_validator("amount", check_fields=False)
    @classmethod
    def _amount(cls, v: str) -> str:
        if not _AMOUNT.fullmatch(v) or Decimal(v) <= 0:
            raise ValueError("amount must be a positive decimal string with at most 18 decimals")
        return v


class PayOutput(_Strict):
    payer: str = Field(pattern=NAME_RE.pattern)
    payee: str
    amount: str

    @field_validator("payee")
    @classmethod
    def _payee(cls, v: str) -> str:
        if v[:2].lower() == "0x":
            from .values import ValueErrorKind, valid_address
            if not _ADDR.fullmatch(v):
                raise ValueError("payee address must be 0x + 40 hex")
            try:
                valid_address(v)  # mixed case must be a valid EIP-55 checksum (engine input.rs::address)
            except ValueErrorKind as exc:
                raise ValueError(str(exc)) from exc
        elif not NAME_RE.fullmatch(v):
            raise ValueError("payee name must match [a-z0-9 _-]{1,32}")
        return v


class IntentPayOutput(PayOutput):
    intent: Literal["pay"]


class LegacyOutput(_Strict):
    payerAddress: str = Field(pattern=_ADDR.pattern)
    payeeAddress: str = Field(pattern=_ADDR.pattern)
    amount: str


FORMATS = ("engine", "intent", "legacy")


def render(draft: Draft, fmt: str = "engine") -> list[dict]:
    if fmt not in FORMATS:
        raise ValueError(f"format must be one of {FORMATS}")
    out = []
    for t in draft.transfers:
        if fmt == "legacy":
            m = LegacyOutput(payerAddress=draft.payer_address, payeeAddress=t.payee_address, amount=t.amount_eth)
        elif fmt == "intent":
            m = IntentPayOutput(intent="pay", payer=draft.payer, payee=str(t.payee.value), amount=t.amount_eth)
        else:
            m = PayOutput(payer=draft.payer, payee=str(t.payee.value), amount=t.amount_eth)
        out.append(json.loads(m.model_dump_json()))
    return out


def write(draft: Draft, out: Path, fmt: str = "engine") -> list[Path]:
    """Single payment -> `out` (a .json path). Batch -> directory `out`/ with pay-NNN.json + manifest.json."""
    payloads = render(draft, fmt)
    written: list[Path] = []
    if len(payloads) == 1 and out.suffix == ".json":
        out.parent.mkdir(parents=True, exist_ok=True)
        with out.open("x", encoding="utf-8") as fh:
            json.dump(payloads[0], fh, indent=2)
            fh.write("\n")
        return [out]
    folder = out if out.suffix != ".json" else out.with_suffix("")
    folder.mkdir(parents=True, exist_ok=False)
    for i, p in enumerate(payloads, 1):
        path = folder / f"pay-{i:03d}.json"
        with path.open("x", encoding="utf-8") as fh:
            json.dump(p, fh, indent=2)
            fh.write("\n")
        written.append(path)
    manifest = {"approved_digest": draft.approved_digest or draft.digest, "count": len(payloads), "total_eth": _eth(draft.total_wei),
                "files": [p.name for p in written], "format": fmt,
                "note": "Run each file through `policy-engine run <file>`; each payment is approved and signed there."}
    with (folder / "manifest.json").open("x", encoding="utf-8") as fh:
        json.dump(manifest, fh, indent=2)
        fh.write("\n")
    return written + [folder / "manifest.json"]


def _eth(wei: int) -> str:
    from .values import wei_to_eth_str
    return wei_to_eth_str(wei)
