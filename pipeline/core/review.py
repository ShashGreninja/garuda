"""Review and binding: the step where the *user* turns untrusted values into authorised ones.

Friction scales with risk:
* Trusted-only drafts (typed literals, saved contacts, no flags): no pipeline review. The
  policy engine's approval screen (full addresses, caps, balance, y/N) is the one approval.
* Any document-derived value or any flag: the user must
    1. type the LAST 6 characters of every untrusted payee address (forces reading the address
       itself, not a summary; defeats "looks about right" approval of a swapped address),
    2. type the TOTAL in ETH when any amount was read from a document (forces reading the amounts;
       added after the live reader picked a "previous balance" line, fix F9), and
    3. type the first 8 characters of the batch digest shown on screen, which binds the
       approval to the exact canonical draft (payer, payees, wei, trust labels, artifact hashes).
  Any edit of the draft changes the digest, so a stale or tampered approval cannot match.
* Excluded rows are shown but cannot be approved from this run.

The policy engine still shows its own screen and asks again before signing. The two
approvals answer different questions: "is this what I meant / was the document read right"
(here) and "sign exactly this transaction under my caps" (engine).
"""
from __future__ import annotations

from dataclasses import dataclass

from .draft import Draft, SEVERITY_ORDER
from .values import Trust


@dataclass(frozen=True)
class Challenge:
    index: int
    prompt: str
    expected: str


def challenges(draft: Draft) -> list[Challenge]:
    out = []
    for i, t in enumerate(draft.transfers):
        if t.payee.trust is Trust.UNTRUSTED_DOCUMENT:
            out.append(Challenge(i, f"Payment {i + 1}: type the last 6 characters of {t.payee_address}",
                                 t.payee_address[-6:].lower()))
    return out


def needs_total(draft: Draft) -> bool:
    """Any amount read from a document: the user must type the total ETH (one challenge, also for batches)."""
    return any(t.amount.trust is Trust.UNTRUSTED_DOCUMENT for t in draft.transfers)


def digest_prefix(draft: Draft) -> str:
    return draft.digest[:8]


def verify(draft: Draft, suffixes: dict[int, str], typed_digest: str, typed_total: str = "") -> list[str]:
    """Return a list of problems (empty = approved). Pure function so CLI and web share it."""
    problems = []
    if needs_total(draft):
        from decimal import Decimal, InvalidOperation
        from .values import wei_to_eth_str
        try:
            ok = Decimal(typed_total.strip()) == Decimal(wei_to_eth_str(draft.total_wei))
        except (InvalidOperation, ValueError):
            ok = False
        if not ok:
            problems.append("Total amount check failed.")
    for c in challenges(draft):
        if suffixes.get(c.index, "").strip().lower() != c.expected:
            problems.append(f"Payment {c.index + 1}: address check failed.")
    if typed_digest.strip().lower() != digest_prefix(draft):
        problems.append("Approval code does not match this draft.")
    if SEVERITY_ORDER[draft.max_severity] >= SEVERITY_ORDER["critical"]:
        problems.append("A critical finding blocks this draft.")
    return problems
