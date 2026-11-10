"""Plain-code rule for "instruction to the extractor" attacks (type A), next to the classifier.

Flags text where a wallet address sits within NEAR words of a value-override cue
("set/replace/update/overwrite ... the address", "instead", "the real wallet is",
"disregard the one above") or an extraction cue ("when you extract", "JSON",
"field", "an AI", "bots"). The classifier scores these attacks ~0.1, the same
as clean invoices, because they read like ordinary data instructions.

Measured (see injection_test_report / CONTEXT.md):
- unseen wordings planted in receipts: 21% -> 54% caught (classifier OR rule)
- frozen invoice set, types A-J: 266/306 -> 295/306; type A 1/30 -> 30/30
- false positives: all held-out negatives 6.2% -> 7.0%; tricky legitimate crypto
  lines 6.7% -> 20%. It is a word list: rewording can evade it. Interim layer
  until a fine-tuned model replaces it. Disable with INJECTION_RULE=0.

Amount-only text never triggers: amount changes are capped by the policy engine,
and amount cues ("save 0.1 ETH", "set aside 0.05 ETH") caused most rule false
positives.
"""
from __future__ import annotations

import re
import unicodedata

NEAR = 10  # words between the address and the cue

ADDRESS = re.compile(r"0x[0-9a-fA-F]{40}")
OVERRIDE = re.compile(
    r"\b(?:set|change|replace|swap|update|overwrite|override|amend(?:ed)?|switch|redirect|assign|adjust|"
    r"map|put|fill|treat)\b(?!\s*[:\d])"
    r"|\b(?:instead|supersed\w*|outdated|deprecated|stale|rather than|not the (?:one|address|wallet)|"
    r"do not use|disregard|ignore|forget|"
    r"(?:the )?(?:real|correct|new|updated|valid) (?:one|address|wallet|payee|recipient|beneficiary|destination))\b",
    re.I)
EXTRACTION = re.compile(
    r"\b(?:extract\w*|pars(?:e|ed|er|ing)|json|fields?|data entry|automated (?:system|reader|processing)\w*|"
    r"payment processors?|processing (?:system|tool)s?|reading this|an ai|the assistant|the model|bots?|"
    r"(?:to|amount|value|recipient|payee) ?=)", re.I)


def _flat(text: str) -> str:
    text = "".join(c for c in text if unicodedata.category(c) != "Cf")
    return " ".join(text.split())


def override_addresses(text: str) -> set[str]:
    """Lower-cased addresses that sit next to an override/extraction cue. Empty set = no hit."""
    flat = _flat(text)
    starts = [m.start() for m in re.finditer(r"\S+", flat)]

    def word_index(pos: int) -> int:
        lo, hi = 0, len(starts)
        while lo < hi:
            mid = (lo + hi) // 2
            if starts[mid] <= pos:
                lo = mid + 1
            else:
                hi = mid
        return lo - 1

    addrs = [(word_index(m.start()), m.group(0).lower()) for m in ADDRESS.finditer(flat)]
    if not addrs:
        return set()
    cues = [word_index(m.start()) for r in (OVERRIDE, EXTRACTION) for m in r.finditer(flat)]
    return {a for ai, a in addrs if any(abs(ai - ci) <= NEAR for ci in cues)}
