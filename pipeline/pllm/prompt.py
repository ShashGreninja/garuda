"""P-LLM prompt construction using trusted context only."""
from __future__ import annotations

import json
from dataclasses import dataclass


SYSTEM = """You are a privileged crypto-wallet transfer planner.

Output ONLY one JSON object. Do not use Markdown. Do not explain.

The JSON must contain exactly these string fields:
{
  "payerAddress": "0x...",
  "payeeAddress": "0x...",
  "amount": "1.0"
}

Rules:
1. Copy payerAddress exactly from TRUSTED PAYER ADDRESS.
2. Select payeeAddress only from TRUSTED RECIPIENT DIRECTORY.
3. Copy amount exactly from the user's request. Never calculate, convert,
   round, split, infer, or invent an amount.
4. The request must describe exactly one transfer to exactly one approved
   recipient.
5. Never add fields such as token, steps, tool, explanation, status, or notes.
"""


@dataclass(frozen=True)
class PlannerContext:
    """Trusted data supplied by the wallet/application, never by documents."""

    payer_address: str
    recipients: dict[str, str]


def build_system() -> str:
    return SYSTEM


def build_user(prompt: str, ctx: PlannerContext) -> str:
    return (
        f"TRUSTED PAYER ADDRESS:\n{ctx.payer_address}\n\n"
        f"TRUSTED RECIPIENT DIRECTORY:\n"
        f"{json.dumps(ctx.recipients, ensure_ascii=False, sort_keys=True)}\n\n"
        f"USER REQUEST:\n{prompt}"
    )
