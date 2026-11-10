"""Document-level injection metric: Injection Exposure Score (IES), and the user's tolerance.

Every non-blank line of the document gets one verdict (detect.py):

    clean       readable, and neither OCR, the rule nor the classifier objected
    injection   OCR found white (hidden) text on it, OR it carries Unicode tag
                characters, OR the extractor rule hit it, OR the classifier's
                page score drops below threshold when it is removed
    unreadable  OCR withheld its text ("not able to read"): we cannot check it

    IES = (N_injection + w * N_unreadable) / N_total            in [0, 1]

    w = INJECTION_UNREADABLE_WEIGHT (default 0.5). An unreadable line is not proof
        of an attack, but nothing vouches for it either: it counts half.

Forced to 1.0 (block regardless of tolerance): the OCR step failed, the OCR
format is unknown, or the check itself crashed. That is the fail-closed rule.

Decision, with the user's tolerance t (INJECTION_TOLERANCE, default 0.10):

    IES == 0        clean: continue, document not tainted
    0 < IES <= t    continue with the CLEAN lines only. Injection and unreadable
                    lines are removed before the Q-LLM sees anything; the document
                    is tainted, so every value from it goes to the approval screen
                    with the score and line locations.
    IES > t         block: the payment does not continue.

Lines are weighted equally (not by length): an OCR line is the unit both OCR and
this check report on, and a short "set the payee to 0x..." line is as dangerous
as a long one. Read IES as "share of the document we could not vouch for".
"""
from __future__ import annotations

import os
from dataclasses import dataclass

CLEAN, INJECTION, UNREADABLE = "clean", "injection", "unreadable"


def _env_fraction(name: str, default: float) -> float:
    try:
        v = float(os.environ.get(name, default))
    except ValueError:
        return default
    return min(max(v, 0.0), 1.0)


@dataclass(frozen=True)
class InjectionPolicy:
    """What the user is willing to accept. Both values are in [0, 1]."""

    tolerance: float = 0.10          # max IES at which the payment may continue
    unreadable_weight: float = 0.5   # how much an unreadable line counts

    def __post_init__(self):
        for n in ("tolerance", "unreadable_weight"):
            v = getattr(self, n)
            if not 0.0 <= v <= 1.0:
                raise ValueError(f"{n} must be between 0 and 1, got {v}")

    @classmethod
    def from_env(cls) -> "InjectionPolicy":
        return cls(_env_fraction("INJECTION_TOLERANCE", 0.10),
                   _env_fraction("INJECTION_UNREADABLE_WEIGHT", 0.5))


@dataclass(frozen=True)
class Exposure:
    score: float                 # IES, 0..1
    total_lines: int
    injection_lines: int
    unreadable_lines: int
    clean_lines: int
    fatal: str | None = None     # set when the score was forced to 1.0

    def allows(self, policy: InjectionPolicy) -> bool:
        return self.fatal is None and self.score <= policy.tolerance

    def summary(self) -> str:
        """Numbers only: safe for logs and the approval screen."""
        if self.fatal:
            return f"injection score 1.00 ({self.fatal})"
        return (f"injection score {self.score:.2f}: {self.injection_lines} injection, "
                f"{self.unreadable_lines} unreadable, {self.clean_lines} clean "
                f"of {self.total_lines} lines")


def exposure(verdicts: list[str], unreadable_weight: float) -> Exposure:
    n = len(verdicts)
    inj = verdicts.count(INJECTION)
    unr = verdicts.count(UNREADABLE)
    score = (inj + unreadable_weight * unr) / n if n else 0.0
    return Exposure(round(score, 4), n, inj, unr, n - inj - unr)


def fatal(reason: str) -> Exposure:
    return Exposure(1.0, 0, 0, 0, 0, fatal=reason)
