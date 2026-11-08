"""Plain-text rendering of a draft for review. Built only from Draft fields, never from model text.

Full 42-character addresses always (truncated addresses invite address poisoning; same rule as the
engine's approval screen, D9/D15). Each value shows where it came from.
"""
from __future__ import annotations

from .draft import Draft
from .values import Trust, wei_to_eth_str

_TRUST = {
    Trust.USER_TYPED: "typed by you",
    Trust.TRUSTED_DIRECTORY: "saved contact",
    Trust.USER_CONFIRMED: "confirmed by you",
    Trust.UNTRUSTED_DOCUMENT: "UNTRUSTED (from document)",
}


def render(draft: Draft) -> str:
    out = [f"Payer wallet : {draft.payer}  ({draft.payer_address})",
           f"Payments     : {len(draft.transfers)}   Total: {wei_to_eth_str(draft.total_wei)} ETH", ""]
    for i, t in enumerate(draft.transfers, 1):
        name = f" [{t.payee_name}]" if t.payee_name else ""
        out.append(f"{i:>3}. {t.amount_eth} ETH -> {t.payee_address}{name}")
        out.append(f"       payee : {_TRUST[t.payee.trust]} - {t.payee.label}")
        out.append(f"       amount: {_TRUST[t.amount.trust]} - {t.amount.label}")
        shown = set()
        for label, ev in (("payee from", t.payee.evidence), ("amount from", t.amount.evidence)):
            if ev and ev.line not in shown:
                shown.add(ev.line)
                page = f"page {ev.page}, " if ev.page else ""
                out.append(f"       {label}: {ev.source} ({page}line {ev.line}, via {ev.extractor}): \"{ev.excerpt}\"")
        for f in t.flags:
            out.append(f"       ! [{f.severity}] {f.message}")
    if draft.excluded:
        out += ["", "Not included (shown for your information, cannot be approved from this run):"]
        for e in draft.excluded:
            out.append(f"   - {e.description}\n       reason: {e.reason}")
    if draft.flags:
        out += ["", "Findings:"]
        for f in draft.flags:
            ex = f"\n       text: \"{f.excerpt[:120]}\"" if f.excerpt else ""
            out.append(f"   [{f.severity}] {f.message}{ex}")
    out += ["", f"Draft digest : {draft.digest}"]
    return "\n".join(out)
