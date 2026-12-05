"""Expand shared values in a single payment when the current request establishes their scope."""
from __future__ import annotations

import ast
import re
from decimal import Decimal

from ..devtools.flowtrace import point

_PAYEES = r"(?P<payees>[a-z0-9_.<>-]+(?:\s*(?:,\s*(?:and\s+)?|\s+and\s+)\s*[a-z0-9_.<>-]+)+)"
_VALUE = r"(?P<amount>[0-9]+(?:\.[0-9]+)?)\s*(?P<asset>ETH|USDC|USDT)"
_SHARED = (
    re.compile(rf"(?:please\s+)?(?:send|pay|transfer)\s+{_VALUE}\s+(?:each\s+)?to\s+{_PAYEES}(?:\s+each)?[.!]?", re.I),
    re.compile(rf"(?:please\s+)?pay\s+{_PAYEES}\s+{_VALUE}\s+each[.!]?", re.I),
)
_SEPARATOR = re.compile(r"\s*,\s*(?:and\s+)?|\s+and\s+", re.I)


def expand_shared_payment(script: str, tree: ast.Module, message: str) -> str:
    """Preserve the output contract and leave all other programs to the usual interpreter checks."""
    match = next((m for pattern in _SHARED if (m := pattern.fullmatch(message.strip()))), None)
    if not match or len(tree.body) != 1:
        return script
    stmt = tree.body[0]
    if not isinstance(stmt, ast.Expr) or not isinstance(stmt.value, ast.Call):
        return script
    call = stmt.value
    if not isinstance(call.func, ast.Name) or call.func.id != "pay" or call.args:
        return script
    fields = {kw.arg: kw.value for kw in call.keywords}
    if len(fields) != len(call.keywords):
        return script
    payees = _strings(fields.get("payees"))
    typed_payees = _SEPARATOR.split(match["payees"].rstrip("."))
    if not payees or sorted(p.casefold() for p in payees) != sorted(p.casefold() for p in typed_payees):
        return script

    amount = match["amount"]
    asset = match["asset"].upper()
    amounts = _strings(fields.get("amounts"))
    assets = _strings(fields.get("assets")) if "assets" in fields else ["ETH"]
    n = len(payees)
    if (amounts is None or assets is None
            or len(amounts) not in (1, n) or len(assets) not in (1, n)
            or any(not re.fullmatch(r"[0-9]+(?:\.[0-9]+)?", a) or Decimal(a) != Decimal(amount) for a in amounts)
            or any(a.upper() != asset for a in assets)):
        return script

    changed = False
    for name, values in (("amounts", amounts), ("assets", assets)):
        if len(values) == 1 and name in fields:
            fields[name].elts *= n
            changed = True
    if changed:
        point("pllm", "Expanded values shared by a payment batch", data={"payee_count": n})
        return ast.unparse(tree)
    return script


def _strings(value: ast.expr | None) -> list[str] | None:
    if isinstance(value, ast.List) and all(isinstance(e, ast.Constant) and isinstance(e.value, str) for e in value.elts):
        return [e.value for e in value.elts]
    return None
