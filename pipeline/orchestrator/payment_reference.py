"""Resolve explicit group references before the model can supply recipient names."""
from __future__ import annotations

import re

from ..catalog.intents import MAX_PAYEES, NAME_RE
from ..core.errors import PipelineError
from ..devtools.flowtrace import point
from ..engine.client import EngineClient
from ..engine.payment_history import load_payment
from ..interpreter.values import CONFIG, Tracked, to_wire
from ..pllm.planner import PlannerContext
from ..ui import UI

_DIRECTORY = (
    r"(?:(?:(?:all|each)(?:\s+of)?\s+)?(?:(?:my|your|the)\s+)?saved\s+payees"
    r"|(?:each|everyone)(?:\s+person)?\s+(?:in|on)\s+(?:(?:my|your|the)\s+)?(?:saved\s+)?payee\s+list)"
)
_VALUE = r"(?P<amount>[0-9]+(?:\.[0-9]+)?)\s*(?P<asset>ETH|USDC|USDT)"
_SAVED_PAYMENT = (
    re.compile(rf"(?:please\s+)?(?:pay|send|transfer)\s+{_VALUE}\s+(?:each\s+)?to\s+{_DIRECTORY}(?:\s+each)?[.!]?", re.I),
    re.compile(rf"(?:please\s+)?pay\s+{_DIRECTORY}\s+{_VALUE}\s+each[.!]?", re.I),
)
_AMBIGUOUS_PAYMENT = re.compile(
    rf"(?:please\s+)?(?:repeat|redo|replay)\s+(?:my|the)\s+(?:last|latest|previous)\s+(?:payment|transaction)"
    rf"(?:\s+of\s+{_VALUE})?\s+(?:to|for)\s+{_DIRECTORY}[.!]?", re.I,
)
_REPLAY = re.compile(
    r"(?:please\s+)?(?:repeat|redo|replay)\s+(?:(?:my|the)\s+)?"
    r"(?:(?P<latest>last|latest|previous)\s+)?(?:payment|transaction)(?:\s+#(?P<number>[1-9][0-9]{0,9}))?[.!]?",
    re.I,
)


def conflicting_recipient_references(message: str) -> bool:
    return bool(_AMBIGUOUS_PAYMENT.fullmatch(message.strip()))


def history_payment_number(message: str) -> int | None:
    match = _REPLAY.fullmatch(message.strip())
    if not match or bool(match["latest"]) == bool(match["number"]):
        return None
    return int(match["number"]) if match["number"] else 1


def replay_payment(engine: EngineClient | None, ctx: PlannerContext, ui: UI, number: int) -> dict | None:
    payment = load_payment(engine, number)
    if payment.payer not in ctx.wallets or any(row.asset not in ctx.assets for row in payment.rows):
        raise PipelineError("E_PLAN_REJECTED", detail="the original wallet or asset is unavailable for replay")
    point("plan", "Looked up a payment in wallet history", data={"payee_count": len(payment.rows)})
    lines = [f"Payment #{number}, initiated {payment.initiated_at:%Y-%m-%d %H:%M UTC}, "
             f"from {payment.payer} on {ctx.network}."]
    for row in payment.rows:
        recipient = f"{row.name} ({row.address})" if row.name else row.address
        lines.append(f"{row.amount} {row.asset} to {recipient}. Previous status: {row.status}.")
    if any(row.status != "confirmed" for row in payment.rows):
        lines.append("Some transfers are pending, unconfirmed, or failed. Repeating the whole payment can send money twice.")
    if not ui.confirm("Is this the payment you want to repeat?", lines):
        return None

    def from_history(value: str) -> Tracked:
        return Tracked(value, CONFIG, "the payment you selected from wallet history")

    args = {"payer": from_history(payment.payer),
            "payees": [from_history(row.address) for row in payment.rows],
            "amounts": [from_history(row.amount) for row in payment.rows],
            "assets": [from_history(row.asset) for row in payment.rows]}
    return {"ok": True, "requests": [{"intent": "pay", "args": to_wire(args), "line": 1}]}


def saved_payment(message: str, ctx: PlannerContext) -> dict | None:
    match = next((m for pattern in _SAVED_PAYMENT if (m := pattern.fullmatch(message.strip()))), None)
    if not match:
        return None

    payees = [p["name"] for p in ctx.payees]
    if not payees:
        raise PipelineError("E_PLAN_REJECTED", detail="the saved payee list is empty or unavailable")
    if (len(payees) > MAX_PAYEES or len(set(payees)) != len(payees)
            or any(not NAME_RE.fullmatch(name) for name in payees)):
        raise PipelineError("E_PLAN_REJECTED", detail="the saved payee list cannot be used as one payment")
    if ctx.default_payer is None:
        raise PipelineError("E_PLAN_REJECTED", detail="the saved-payee payment needs a default wallet")
    asset = match["asset"].upper()
    if asset != "ETH" and asset not in ctx.assets:
        raise PipelineError("E_PLAN_REJECTED", detail=f"{asset} is unavailable for payment on the active network")

    args = {"payer": ctx.default_payer,
            "payees": [Tracked(name, CONFIG, "the engine's saved payee list") for name in payees],
            "amounts": [match["amount"]] * len(payees)}
    if asset != "ETH":
        args["assets"] = [asset] * len(payees)
    point("plan", "Resolved the saved payee list", data={"payee_count": len(payees)})
    return {"ok": True, "requests": [{"intent": "pay", "args": to_wire(args), "line": 1}]}
