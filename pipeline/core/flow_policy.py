"""CaMeL data-flow check: may an argument hold this value?

Two rules, both from the utility's manifest, not from the utility's code, so a
utility can't quietly widen what it accepts:

- `untrusted_allowed`: may an argument hold an untrusted value? Arguments
  missing from it default to "never".
- `contact_kinds`: an argument labelled `Prov.CONTACT` ("from your saved
  data") is checked independently instead of trusting the handler's label.
  A saved payee name is confirmed by asking the policy engine, a wallet name or
  own-wallet address against the engine's payer list. An argument missing from
  `contact_kinds`, or a label that can't be confirmed, is blocked.
"""
from __future__ import annotations

from typing import Protocol

from .errors import PipelineError
from .provenance import Prov, Value


class Contacts(Protocol):
    """Independent answers about the user's saved data (implemented by the session)."""

    def payee_saved(self, name: str) -> bool | None: ...
    def is_wallet(self, name: str) -> bool | None: ...
    def is_own_address(self, address: str) -> bool | None: ...


def _contact_confirmed(kind: str, value: object, contacts: Contacts) -> bool:
    if not isinstance(value, str):
        return False
    if kind == "wallet":
        return contacts.is_wallet(value) is True
    if kind == "payee":
        if value.lower().startswith("0x"):          # one of the user's own wallets, paid by address
            return contacts.is_own_address(value) is True
        return contacts.payee_saved(value) is True
    return False


def check(manifest: dict, args: dict[str, Value], contacts: Contacts | None = None) -> list[str]:
    """Raise on a violation; return warnings for 'flagged' values."""
    rules = manifest.get("untrusted_allowed", {})
    kinds = manifest.get("contact_kinds", {})
    warnings: list[str] = []
    for arg, value in args.items():
        if not isinstance(value, Value):
            continue
        if value.prov is Prov.CONTACT:
            kind = kinds.get(arg)
            if contacts is None or kind is None or not _contact_confirmed(kind, value.value, contacts):
                raise PipelineError("E_CONTACT_UNCONFIRMED", arg=arg)
            continue
        if value.prov is not Prov.UNTRUSTED:
            continue
        rule = rules.get(arg, "never")
        if rule == "never":
            raise PipelineError("E_FLOW_BLOCKED", source=value.source, arg=arg)
        if rule == "user_pick" and not value.picked:
            raise PipelineError("E_FLOW_BLOCKED", source=value.source, arg=arg)
        warnings.append(f"'{arg}' comes from {value.source} (untrusted)")
        if value.tainted:
            warnings.append(f"{value.source} contained hidden characters or lines that could not be verified; "
                            "treat it with suspicion")
    return list(dict.fromkeys(warnings))   # same source for several args: say it once
