"""Provenance labels: every value an action uses carries one."""
from __future__ import annotations

from dataclasses import dataclass
from enum import Enum


class Prov(str, Enum):
    USER = "user"            # typed by the user
    CONTACT = "contact"      # from the user's own saved data (policy-engine payer/payee lists)
    CONFIG = "config"        # from local configuration (e.g. PIPELINE_DEFAULT_PAYER)
    UNTRUSTED = "untrusted"  # produced by a reader from untrusted content


@dataclass(frozen=True)
class Value:
    value: object
    prov: Prov
    source: str               # shown to the user, e.g. "typed by you", "invoice.txt chunk 0"
    tainted: bool = False     # the source content looked manipulated (e.g. hidden characters)
    picked: bool = False      # the user explicitly chose this value from shown candidates

    @property
    def trusted(self) -> bool:
        return self.prov is not Prov.UNTRUSTED and not self.tainted
