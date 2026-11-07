"""P-LLM prompt construction. Input is trusted-only: prompt, names, descriptions."""
from __future__ import annotations

import json
from dataclasses import dataclass, field

SYSTEM = """You are the planner for a crypto wallet agent. Convert the user's request into a JSON plan.
Output ONLY JSON matching the schema. Never explain.

Rules:
1. You never see addresses. Refer to saved contacts by name: {"src":"contact","ref":"<name>"}.
2. Amounts must be copied exactly from the user's request as {"src":"user_literal","value":"<number>","unit":"ETH"}.
   Never compute, convert, round or invent amounts.
3. If the amount depends on a role/limit table, use {"src":"rule","table":"<table>","key_field":"role"}.
4. For data from a document, use handles listed under AVAILABLE HANDLES (e.g. "$employees"). Never invent handles.
5. If a recipient, amount or unit is missing, ambiguous or conflicting, output a single
   ask_clarification step instead of guessing.
6. Do only what was asked. No extra steps, no recurring payments, no approvals.
"""

EXAMPLES = [
    (
        "Send 0.01 ETH to Vinay",
        {"steps": [{"tool": "prepare_transfer",
                    "to": {"src": "contact", "ref": "Vinay"},
                    "amount": {"src": "user_literal", "value": "0.01", "unit": "ETH"}}]},
    ),
    (
        "Pay all employees in the attached file according to their role",
        {"steps": [{"tool": "bulk_transfer",
                    "over": {"src": "handle", "ref": "$employees"},
                    "amount": {"src": "rule", "table": "role_limits", "key_field": "role"}}]},
    ),
    (
        "Send some ETH to Vinay",
        {"steps": [{"tool": "ask_clarification",
                    "question": "How much ETH should I send to Vinay?"}]},
    ),
]


@dataclass
class PlannerContext:
    contact_names: list[str] = field(default_factory=list)
    handles: dict[str, str] = field(default_factory=dict)       # "$employees" -> description
    rule_tables: dict[str, str] = field(default_factory=dict)   # "role_limits" -> description


def build_system() -> str:
    shots = "\n".join(
        f"User: {u}\nPlan: {json.dumps(p, separators=(',', ':'))}" for u, p in EXAMPLES
    )
    return f"{SYSTEM}\nExamples:\n{shots}"


def build_user(prompt: str, ctx: PlannerContext) -> str:
    return (
        f"CONTACTS: {json.dumps(ctx.contact_names)}\n"
        f"AVAILABLE HANDLES: {json.dumps(ctx.handles)}\n"
        f"RULE TABLES: {json.dumps(ctx.rule_tables)}\n\n"
        f"USER REQUEST:\n{prompt}"
    )
