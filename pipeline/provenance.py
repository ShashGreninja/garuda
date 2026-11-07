"""Provenance labels: every value the interpreter handles carries one."""
from __future__ import annotations

from dataclasses import dataclass
from enum import Enum


class Prov(str, Enum):
    USER = "user"            # literal typed by the user in the prompt
    CONTACT = "contact"      # resolved from the local address book
    RULE = "rule"            # looked up in a trusted local policy table
    UNTRUSTED = "untrusted"  # came out of the Q-LLM (PDF / web / image)


@dataclass(frozen=True)
class Value:
    value: object
    prov: Prov
    source: str              # human-readable origin, shown on the approval screen
    tainted: bool = False    # detectors scored the originating content as suspicious

    @property
    def trusted(self) -> bool:
        return self.prov is not Prov.UNTRUSTED and not self.tainted
