"""Mask addresses (and, for the cloud, names and PII) before text reaches a model.

The Vault lives in the CLI session object, outside the LangGraph state, so it
is never checkpointed and never passed to a model. Models only ever see tokens
like <ADDR_1>; code maps them back when building the payload.
"""
from __future__ import annotations

import re
from dataclasses import dataclass, field

from eth_utils import is_checksum_address, to_checksum_address

from ..errors import PipelineError

ADDRESS = re.compile(r"(?<![0-9A-Za-z])0[xX][0-9a-fA-F]{40}(?![0-9A-Za-z])")
HEXISH = re.compile(r"(?<![0-9A-Za-z])0[xX][0-9a-fA-F]{8,}(?![0-9A-Za-z])")
TOKEN = re.compile(r"<ADDR_[0-9]{1,3}>")
EMAIL = re.compile(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b")
# Needs a leading + or separators, so plain amounts like "1000000000 wei" are never masked.
PHONE = re.compile(r"(?<![0-9A-Za-z])(?:\+[0-9][0-9 ()-]{7,}[0-9]|[0-9]{3}[ -][0-9]{3}[ -][0-9]{4})(?![0-9A-Za-z])")


def has_checksum_casing(addr: str) -> bool:
    body = addr[2:]
    return body != body.lower() and body != body.upper()


@dataclass
class AddressEntry:
    address: str          # EIP-55 form
    had_checksum: bool    # the user typed mixed case that passed EIP-55


@dataclass
class Vault:
    entries: dict[str, AddressEntry] = field(default_factory=dict)

    def _token_for(self, checksummed: str, had_checksum: bool) -> str:
        for tok, entry in self.entries.items():
            if entry.address == checksummed:
                entry.had_checksum = entry.had_checksum or had_checksum
                return tok
        tok = f"<ADDR_{len(self.entries) + 1}>"
        self.entries[tok] = AddressEntry(checksummed, had_checksum)
        return tok

    def mask(self, text: str) -> str:
        """Replace every address with a token. Rejects malformed or bad-checksum addresses."""
        for m in HEXISH.finditer(text):
            if len(m.group(0)) != 42:
                shown = m.group(0)[:10] + "…" if len(m.group(0)) > 12 else m.group(0)
                raise PipelineError("E_BAD_ADDRESS", value=shown)

        def repl(m: re.Match) -> str:
            raw = m.group(0)
            raw = "0x" + raw[2:]
            mixed = has_checksum_casing(raw)
            if mixed and not is_checksum_address(raw):
                raise PipelineError("E_BAD_CHECKSUM")
            return self._token_for(to_checksum_address(raw), mixed)

        return ADDRESS.sub(repl, text)

    def get(self, token: str) -> AddressEntry | None:
        return self.entries.get(token)

    def token_of(self, address: str) -> str | None:
        for tok, entry in self.entries.items():
            if entry.address.lower() == address.lower():
                return tok
        return None

    def unmask(self, text: str) -> str:
        """For display to the user only. Never send the result to a model."""
        return TOKEN.sub(lambda m: self.entries[m.group(0)].address if m.group(0) in self.entries else m.group(0), text)


class CloudMasker:
    """Extra masking for OpenRouter: names and PII become tokens, mapped back after.

    Addresses are already tokens by the time text gets here (Vault.mask ran in
    ingest), except in document chunks, where `mask_addresses=True` handles them.
    """

    def __init__(self, wallet_names: list[str] = (), payee_names: list[str] = (), mask_addresses: bool = False):
        self.forward: dict[str, str] = {}
        self.back: dict[str, str] = {}
        self._mask_addresses = mask_addresses
        for prefix, names in (("WALLET", wallet_names), ("PAYEE", payee_names)):
            for i, name in enumerate(sorted({n for n in names if n}, key=len, reverse=True), start=1):
                tok = f"<{prefix}_{i}>"
                self.forward[name] = tok
                self.back[tok] = name
        self._pii = 0
        self._addr = 0

    def _new(self, kind: str, value: str) -> str:
        for tok, original in self.back.items():
            if original == value and tok.startswith(f"<{kind}_"):
                return tok
        if kind == "PII":
            self._pii += 1
            tok = f"<PII_{self._pii}>"
        else:
            self._addr += 1
            tok = f"<CADDR_{self._addr}>"
        self.back[tok] = value
        return tok

    def mask(self, text: str) -> str:
        if self._mask_addresses:
            text = ADDRESS.sub(lambda m: self._new("CADDR", m.group(0)), text)
        text = EMAIL.sub(lambda m: self._new("PII", m.group(0)), text)
        text = PHONE.sub(lambda m: self._new("PII", m.group(0)), text)
        for name, tok in self.forward.items():
            text = re.sub(rf"(?<![A-Za-z0-9_]){re.escape(name)}(?![A-Za-z0-9_])", tok, text, flags=re.IGNORECASE)
        return text

    def unmask_obj(self, obj):
        if isinstance(obj, str):
            for tok, original in self.back.items():
                obj = obj.replace(tok, original)
            return obj
        if isinstance(obj, list):
            return [self.unmask_obj(v) for v in obj]
        if isinstance(obj, dict):
            return {k: self.unmask_obj(v) for k, v in obj.items()}
        return obj
