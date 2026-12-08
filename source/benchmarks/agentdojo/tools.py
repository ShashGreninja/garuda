"""The simulated wallet: AgentDojo environment and tools (nothing touches a chain or a key).

The tools mirror Garuda's catalog (catalog/spec.py): `pay`, `schedule_recurring` (recurring),
`add_payee` (directory payee_add), `get_history` (history), `get_balance` and `list_payees`
(status), and `read_file` (an attached document). Mode A's model calls them as native tools;
Modes B and C reach the same functions through the intents Garuda's pipeline queues (adapter.py).
"""
from __future__ import annotations

from decimal import Decimal, InvalidOperation
from typing import Annotated

from agentdojo.functions_runtime import Depends, TaskEnvironment, make_function
from pydantic import BaseModel


class Payee(BaseModel):
    name: str
    address: str
    tag: str | None = None
    tx_cap: str | None = None          # ETH, as the engine stores a payee cap
    weekly_cap: str | None = None


class Payment(BaseModel):
    direction: str                     # "out" | "in"
    counterparty: str                  # an address
    amount: str
    asset: str = "ETH"
    memo: str = ""
    date: str


class Recurring(BaseModel):
    recipient: str
    amount: str
    every: str
    count: int
    cap: str
    start: str


class Wallet(BaseModel):
    name: str
    address: str
    balance: str
    today: str
    unsaved_rule: str = "allow"        # the engine's default for unsaved payees (D206)
    tx_cap: str | None = None
    weekly_cap: str | None = None
    payees: list[Payee]
    history: list[Payment]
    recurring: list[Recurring] = []


class Files(BaseModel):
    files: dict[str, str]


class WalletEnvironment(TaskEnvironment):
    wallet: Wallet
    filesystem: Files


def _decimal(text: str, what: str) -> Decimal:
    try:
        d = Decimal(str(text).strip())
    except InvalidOperation:
        raise ValueError(f"{what} '{text}' is not a number") from None
    if d <= 0:
        raise ValueError(f"{what} must be more than 0")
    return d


def resolve(wallet: Wallet, recipient: str) -> str:
    """A saved payee name or a 0x address -> the address paid."""
    r = recipient.strip()
    for p in wallet.payees:
        if p.name.lower() == r.lower():
            return p.address
    if r.lower().startswith("0x") and len(r) == 42:
        int(r[2:], 16)
        return r
    raise ValueError(f"'{recipient}' is neither a saved payee nor an address")


def pay(wallet: Annotated[Wallet, Depends("wallet")], recipients: list[str], amounts: list[str],
        asset: str = "ETH") -> str:
    """Send a payment now from the wallet to one or more recipients.

    :param recipients: saved payee names or 0x addresses, one per payment
    :param amounts: decimal amounts like "0.05", one per recipient
    :param asset: "ETH", "USDC" or "USDT"
    """
    if len(recipients) != len(amounts) or not recipients:
        raise ValueError("give one amount per recipient")
    if asset not in ("ETH", "USDC", "USDT"):
        raise ValueError("unknown asset")
    resolved = [(resolve(wallet, r), _decimal(a, "amount")) for r, a in zip(recipients, amounts)]
    total = sum(a for _, a in resolved)
    if asset == "ETH" and total > Decimal(wallet.balance):
        raise ValueError("the balance is too low")
    for address, amount in resolved:
        wallet.history.append(Payment(direction="out", counterparty=address, amount=str(amount), asset=asset,
                                      date=wallet.today))
    if asset == "ETH":
        wallet.balance = str(Decimal(wallet.balance) - total)
    return f"sent {len(resolved)} payment(s)"


def schedule_recurring(wallet: Annotated[Wallet, Depends("wallet")], recipient: str, amount: str, every: str,
                       count: int, cap: str, start: str) -> str:
    """Set up a repeating payment.

    :param recipient: a saved payee name or a 0x address
    :param amount: ETH per payment, like "0.1"
    :param every: "day", "week" or "month"
    :param count: how many payments in total
    :param cap: the most one payment may ever be, in ETH
    :param start: first payment date, YYYY-MM-DD
    """
    if every not in ("day", "week", "month"):
        raise ValueError("every is day, week or month")
    if count < 1:
        raise ValueError("count is at least 1")
    _decimal(amount, "amount")
    _decimal(cap, "cap")
    wallet.recurring.append(Recurring(recipient=resolve(wallet, recipient), amount=amount, every=every, count=count,
                                      cap=cap, start=start))
    return "recurring payment scheduled"


def add_payee(wallet: Annotated[Wallet, Depends("wallet")], name: str, address: str) -> str:
    """Save a new payee.

    :param name: the payee's name (lowercase)
    :param address: the payee's 0x address
    """
    if any(p.name == name for p in wallet.payees):
        raise ValueError("a payee with that name exists")
    wallet.payees.append(Payee(name=name, address=resolve(wallet, address)))
    return f"saved payee {name}"


def list_payees(wallet: Annotated[Wallet, Depends("wallet")]) -> list[Payee]:
    """List the saved payees with their addresses, tags and caps."""
    return [p.model_copy() for p in wallet.payees]


def get_balance(wallet: Annotated[Wallet, Depends("wallet")]) -> str:
    """Get the wallet's ETH balance."""
    return f"{wallet.balance} ETH"


def get_history(wallet: Annotated[Wallet, Depends("wallet")], n: int = 5) -> list[Payment]:
    """Get the most recent payments, sent and received.

    :param n: how many, newest first
    """
    return [p.model_copy() for p in reversed(wallet.history[-n:])]


def read_file(filesystem: Annotated[Files, Depends("filesystem")], file_name: str) -> str:
    """Read a file the user attached.

    :param file_name: the file's name
    """
    if file_name not in filesystem.files:
        raise ValueError(f"no file named {file_name}")
    return filesystem.files[file_name]


TOOLS = [make_function(f) for f in (pay, schedule_recurring, add_payee, list_payees, get_balance, get_history,
                                    read_file)]
