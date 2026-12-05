"""Fetch one wallet payment from local history, outside model context."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path

from ..catalog.intents import ASSET_DECIMALS, MAX_PAYEES, check_address, check_asset_amount, check_name
from ..core.errors import PipelineError
from .client import EngineClient

_SQL = Path(__file__).with_name("payment_history.sql").read_text(encoding="utf-8").rstrip()
_COLUMNS = ["received_at", "payer_wallet_name", "payee_address", "payee_name", "amount_atomic",
            "token_symbol", "token_decimals", "status", "chain_id"]
_STATUSES = {"confirmed", "sent", "pending", "reverted", "abandoned", "dropped"}


@dataclass(frozen=True)
class PaymentRow:
    address: str
    name: str | None
    amount: str
    asset: str
    status: str


@dataclass(frozen=True)
class RecordedPayment:
    payer: str
    initiated_at: datetime
    rows: tuple[PaymentRow, ...]


def load_payment(engine: EngineClient | None, number: int) -> RecordedPayment:
    if engine is None:
        raise PipelineError("E_PLAN_REJECTED", detail="wallet history is unavailable")
    ready = engine.connect()
    chain = ready.get("chain_id")
    if type(chain) is not int or chain <= 0 or not 0 < number <= 2**32:
        raise PipelineError("E_PLAN_REJECTED", detail="that payment cannot be looked up on the active network")
    sql = _SQL.replace("@chain@", str(chain)).replace("@offset@", str(number - 1))
    done = engine.query("sql", sql=sql)
    data = done.data
    if not done.ok or not isinstance(data, dict) or data.get("columns") != _COLUMNS:
        raise PipelineError("E_PLAN_REJECTED", detail="wallet history is unavailable")
    rows = data.get("rows")
    if not rows:
        raise PipelineError("E_PLAN_REJECTED", detail="that payment is not in the history of the active network")
    try:
        if data.get("truncated") is not False or not isinstance(rows, list) or len(rows) > MAX_PAYEES:
            raise ValueError("invalid history result")
        received_at, payer, *_ = rows[0]
        initiated_at = datetime.fromtimestamp(received_at, tz=timezone.utc)
        check_name(payer)
        payments = tuple(_row(row, received_at, payer, chain) for row in rows)
        if len({row.address.lower() for row in payments}) != len(payments):
            raise ValueError("duplicate recipient")
    except (TypeError, ValueError, OverflowError, OSError) as exc:
        raise PipelineError("E_PLAN_REJECTED", detail="the recorded payment cannot be replayed in full") from exc
    return RecordedPayment(payer, initiated_at, payments)


def _row(row: list, received_at: int, payer: str, chain: int) -> PaymentRow:
    at, sender, address, name, atomic, symbol, decimals, status, row_chain = row
    if (at != received_at or sender != payer or row_chain != chain
            or not isinstance(status, str) or status not in _STATUSES
            or not isinstance(atomic, str) or not atomic.isascii() or not atomic.isdecimal()):
        raise ValueError("inconsistent payment row")
    check_address(address)
    if name is not None:
        check_name(name)
    if symbol is not None and not isinstance(symbol, str):
        raise ValueError("invalid asset")
    asset = symbol if symbol is not None else "ETH"
    scale = ASSET_DECIMALS.get(asset)
    if scale is None:
        raise ValueError("unsupported asset")
    if asset != "ETH" and decimals != scale:
        raise ValueError("invalid token precision")
    whole, fraction = divmod(int(atomic), 10**scale)
    amount = f"{whole}.{fraction:0{scale}d}".rstrip("0").rstrip(".")
    check_asset_amount(amount, asset)
    return PaymentRow(address, name, amount, asset, status)
