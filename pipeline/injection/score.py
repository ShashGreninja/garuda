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

import math
import os
from dataclasses import dataclass

from .profile import resolve as _resolve_profile

CLEAN, INJECTION, UNREADABLE = "clean", "injection", "unreadable"


def env_fraction(name: str, default: float) -> float:
    """A number in [0, 1] from the environment; junk, NaN or inf -> default, out of range -> clamped."""
    try:
        v = float(os.environ.get(name, default))
    except ValueError:
        return default
    if not math.isfinite(v):
        return default
    return min(max(v, 0.0), 1.0)


def env_count(name: str, default: int) -> int:
    """A positive whole number from the environment; anything else -> default."""
    try:
        v = int(os.environ.get(name, default))
    except ValueError:
        return default
    return v if v >= 1 else default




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
        return cls(env_fraction("INJECTION_TOLERANCE", 0.10),
                   env_fraction("INJECTION_UNREADABLE_WEIGHT", 0.5))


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


# ======================================================================================
# Combined score: what the scan message's `combined_score` carries (DECISIONS D26).
#
#   A  attack evidence   = 1 - prod_blocks(1 - w_b * c(p_b)) * prod_hits(1 - w_i * d_i)
#   C  coverage gap      = sum_i(w_i * [line i unverified]) / sum_i(w_i)
#   S  combined score    = 1 - (1 - A) * (1 - COVERAGE_WEIGHT * C)
#
#   w      RELEVANT_WEIGHT (1.0) if the line, or any line of the block, is within
#          RELEVANCE_RADIUS lines of a line holding an address or an amount;
#          otherwise OTHER_WEIGHT (0.6)
#   c(p)   max(0, (p - NOISE_FLOOR) / (1 - NOISE_FLOOR)): classifier block score
#          above the noise floor, rescaled to 0..1
#   d      deterministic hit weights (HIT_WEIGHTS), the strongest one per line
#
# Noisy-OR for A: one strong signal is enough, however long the document (IES, the
# average above, gave a single redirect line in 1,000 lines 0.001). The noise floor
# stops many near-zero blocks adding up. C is a weighted share, kept separate because
# an unverified line is missing evidence, not evidence of an attack.
#
# Decision: S < CONFIRM_AT -> proceed; CONFIRM_AT <= S < BLOCK_AT -> confirm (the
# document is tainted); S >= BLOCK_AT -> block. Any failure is S = 1.0 (ScanFailed).
# The constants were reasoned, then checked on labelled data (D32). BLOCK_AT depends on
# the model: a confident hit away from an address or amount scores 0.6 x c(p) < 0.60,
# so a fine-tuned model is run at 0.58 (INJECTION_BLOCK_AT, D33; default from profile.py, D35).
# ======================================================================================
NOISE_FLOOR = 0.10
RELEVANT_WEIGHT = 1.0
OTHER_WEIGHT = 0.6
RELEVANCE_RADIUS = 2
COVERAGE_WEIGHT = 0.5
HIT_WEIGHTS = {"hidden tag characters": 1.0, "rule": 0.95, "white text": 0.55}
CONFIRM_AT = 0.15
BLOCK_AT = max(CONFIRM_AT, env_fraction("INJECTION_BLOCK_AT", _resolve_profile().block_at))

PROCEED, CONFIRM, BLOCK = "proceed", "confirm", "block"


@dataclass(frozen=True)
class CombinedScore:
    attack: float        # A
    coverage: float      # C
    score: float         # S, the scan message's combined_score
    decision: str        # PROCEED / CONFIRM / BLOCK

    def summary(self) -> str:
        """Numbers only: safe for logs and the approval screen."""
        return f"injection score {self.score:.2f} (attack {self.attack:.2f}, unverified {self.coverage:.2f})"


def noise_floored(p: float) -> float:
    return max(0.0, (p - NOISE_FLOOR) / (1.0 - NOISE_FLOOR))


def relevance_weights(relevant: list[bool]) -> list[float]:
    """Per line: RELEVANT_WEIGHT within RELEVANCE_RADIUS lines of a relevant line, else OTHER_WEIGHT."""
    n = len(relevant)
    marks = [i for i, r in enumerate(relevant) if r]
    near = [False] * n
    for i in marks:
        for j in range(max(0, i - RELEVANCE_RADIUS), min(n, i + RELEVANCE_RADIUS + 1)):
            near[j] = True
    return [RELEVANT_WEIGHT if x else OTHER_WEIGHT for x in near]


def decide(score: float) -> str:
    if score >= BLOCK_AT:
        return BLOCK
    if score >= CONFIRM_AT:
        return CONFIRM
    return PROCEED


def combined(weights: list[float], unverified: list[bool], blocks: list[tuple[list[int], float]],
             hits: dict[int, list[str]]) -> CombinedScore:
    """weights/unverified: one entry per line (positions). blocks: (line positions, classifier
    score). hits: line position -> deterministic sources (keys of HIT_WEIGHTS; others ignored)."""
    survive = 1.0
    for positions, p in blocks:
        w = max((weights[i] for i in positions), default=OTHER_WEIGHT)
        survive *= 1.0 - w * noise_floored(p)
    for i, sources in hits.items():
        d = max((HIT_WEIGHTS[s] for s in sources if s in HIT_WEIGHTS), default=0.0)
        survive *= 1.0 - weights[i] * d
    attack = 1.0 - survive
    total = sum(weights)
    coverage = sum(w for w, u in zip(weights, unverified) if u) / total if total else 0.0
    score = 1.0 - (1.0 - attack) * (1.0 - COVERAGE_WEIGHT * coverage)
    score = min(max(score, 0.0), 1.0)
    return CombinedScore(round(attack, 4), round(coverage, 4), round(score, 4), decide(score))
