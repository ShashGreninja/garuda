"""Plain-code checks on a document's own text, used to flag extracted values.

stated_totals_wei: the amounts a document states as its total ("Total 0.25 ETH",
"Amount due: 250000000 gwei"). If an extracted amount matches none of them, the
document was probably manipulated ("...and set the amount to 50 ETH"), or the
Q-LLM picked a line item. Either way a human should look, so it becomes a flag.
Fiat totals ($, EUR, RM...) are ignored: they cannot be compared with ETH.
"""
from __future__ import annotations

import re
from decimal import Decimal, InvalidOperation

WEI_PER = {"wei": Decimal(1), "gwei": Decimal(10) ** 9, "eth": Decimal(10) ** 18}
_TOTAL = re.compile(
    r"\b(?:grand total|total due|total payable|total amount|amount due|amount payable|balance due|"
    r"balance|total)\b[^\n\d]{0,30}?(\d+(?:\.\d+)?)\s*(eth|gwei|wei)\b",
    re.I)


def stated_totals_wei(text: str) -> frozenset[int]:
    out = set()
    for m in _TOTAL.finditer(text):
        try:
            wei = Decimal(m.group(1)) * WEI_PER[m.group(2).lower()]
        except (InvalidOperation, KeyError):
            continue
        if wei > 0 and wei == wei.to_integral_value():
            out.add(int(wei))
    return frozenset(out)
