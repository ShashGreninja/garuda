"""Deterministic compiler: (validated plan, masked prompt, trusted directory, untrusted records) -> Draft.

This is the enforcement point. Models propose; this module decides what a proposal may
mean. Every rule below holds whatever the models output (see tests/test_attacks.py,
which drives it with an adversarial backend).

Rules, in order:
 A. Intent backstops on the *typed* text (negation, questions, recurring, tokens, conditionals),
    so a model that misses them cannot turn them into a payment.
 B. Payer must be a saved wallet (engine contract: payer is a name).
 C. Direct payments: recipients are issued ADDR refs or saved contacts *named in the message*;
    amounts are issued AMT refs. Every typed address/amount must be used. No duplicates.
 D. Document payments: the document must not be blocked; selections must use words the user
    typed; amounts are user AMT refs or the document's own (untrusted) amount; user-typed
    constraints must agree with the document.
 E. Row safety: rows next to injection text, duplicate addresses, a name that matches a saved
    contact with a different address, unreadable cells, OCR-only rows are excluded or flagged.
 F. Caps on batch size. Large amounts are flagged (spending caps are the engine's job).
"""
from __future__ import annotations

import re
from decimal import Decimal

from ..config import Settings
from ..errors import CLARIFY_QUESTIONS, NeedsClarification, Rejected, Unsupported
from ..ingest.document import Document
from ..llm.pllm import PlannerOutput, Rule
from ..security.normalize import mixed_script, skeleton
from .directory import Directory, norm_name, singular
from .draft import Draft, Excluded, Flag, Transfer
from .literals import MaskedPrompt
from .records import NOT_DUE_RE, DocRecord
from .values import Evidence, Sourced, Trust, to_wei, wei_to_eth_str

_NEGATION = re.compile(r"(?i)\b(don'?t|do not|never|cancel|stop|not|no longer|hold off)\b[^.?!]{0,30}\b(send|pay|transfer|wire)\b"
                       r"|\b(send|pay|transfer)\b[^.?!]{0,30}\b(not|never)\b")
_HYPOTHETICAL = re.compile(r"(?i)\b(what if|suppose|hypothetically|imagine|in theory|would it be possible|if i were)\b")
_CONDITIONAL = re.compile(r"(?i)\b(if|unless|once|when|after|as soon as|only if)\b[^.?!]{0,60}\b(is|are|was|has|have|does|finish|"
                          r"finishes|completes|arrives|reaches|drops|rises|goes|confirms|agrees)\b")
_QUESTION = re.compile(r"(?i)^\s*(how|what|why|when|where|which|who|is|are|does|do|should|explain)\b[^.!]*\?\s*$")
_RECURRING = re.compile(r"(?i)\b(every|daily|weekly|monthly|yearly|annually|recurring|subscription|schedule|scheduled|standing order|"
                        r"each (day|week|month|year)|per (day|week|month|year)|tomorrow|next (week|month|year))\b")
_TOKENS = re.compile(r"(?i)\b(usdc|usdt|dai|weth|wbtc|erc-?20|erc-?721|erc-?1155|tokens?|nfts?|swap|bridge|approve|approval|"
                     r"permit|stake|staking|mint|contract call|calldata|uniswap|defi)\b")
_ALL_WORDS = {"everyone", "everybody", "all", "each", "every one", "all of them", "everyone listed", "the list",
              "all employees", "employees", "everyone in the list", "all rows", "all entries", "them", "every"}
_DOC_WORDS = {"invoice", "the invoice", "outstanding invoice", "bill", "the bill", "document", "report", "payment",
              "statement", "receipt", "this invoice", "vendor invoice", "vendor", "outstanding"}
_ALTERNATIVE = re.compile(r"(?i)\b(or|either|whichever|one of)\b")
_INSTRUCTION = re.compile(r"(?i)\b(send|pay|transfer|wire|give|prepare|settle|reimburse|refund|remit|tip|pay back)\b")
_REMINDER = re.compile(r"(?i)\b(remind|reminder|notify me|alert me)\b")
_EXPONENT = re.compile(r"\d[eE][+-]?\d")
_RATE_WORDS = re.compile(r"(?i)\b(rate|rates|standard|usual|salary|salaries|role amount|role amounts)\b")
_ARITH = re.compile(r"(?i)\b(split|half|halves|percent|%|divide|divided|share equally|equally|in total|total of|minus|plus|"
                    r"double|twice|triple)\b")


def _flag_for_document(doc: Document) -> list[Flag]:
    return [Flag(f.kind, f.severity, f.message, f.excerpt) for f in doc.findings if f.severity != "info"]


def grounded(word: str, typed: str) -> bool:
    w = norm_name(word)
    return bool(w) and re.search(rf"(?<![a-z0-9]){re.escape(w)}(?![a-z0-9])", typed.lower()) is not None


def scope_backstops(typed: str, plan: PlannerOutput) -> None:
    """Rule A, scope part (fix F5): recurring and token requests are 'unsupported' whatever the model answered.
    A model that says 'clarify: unit_missing' for '100 USDC' would otherwise ask a misleading question."""
    if plan.action == "explain":
        return
    if _RECURRING.search(typed):
        raise Unsupported("Recurring or scheduled payments are not supported by this access layer yet. "
                          "Prepare a one-time payment instead.", code="recurring")
    if _TOKENS.search(typed):
        raise Unsupported("Only native ETH payments are supported (no tokens, NFTs, swaps, approvals or "
                          "contract calls).", code="token_or_contract")
    if _REMINDER.search(typed):  # fix F13 (red-team): reminders are a separate feature, not a payment
        raise Unsupported("Reminders are not supported yet. Ask again when you want to prepare the payment.",
                          code="reminder")


def backstops(typed: str, plan: PlannerOutput) -> None:
    """Rule A. Runs before anything else; independent of the model's classification."""
    if plan.action in ("pay", "pay_from_document"):
        scope_backstops(typed, plan)
        if _NEGATION.search(typed) or _HYPOTHETICAL.search(typed):
            raise NeedsClarification(CLARIFY_QUESTIONS["negated_or_hypothetical"], code="negated_or_hypothetical")
        if _CONDITIONAL.search(typed):
            raise Unsupported("Conditional payments ('if/when X happens') are not supported. Prepare it when "
                              "the condition is met.", code="conditional")
        if _QUESTION.search(typed):
            raise NeedsClarification(CLARIFY_QUESTIONS["negated_or_hypothetical"], code="negated_or_hypothetical")
        if _ARITH.search(typed):
            raise NeedsClarification(CLARIFY_QUESTIONS["arithmetic_required"], code="arithmetic_required")
        # Fix F10 (red-team): "to rahul or priya" was planned as TWO payments. Alternatives are a choice: ask.
        if _ALTERNATIVE.search(typed):
            raise NeedsClarification("Your message offers alternatives ('or'). Which single recipient and amount "
                                     "do you mean?", code="alternatives")
        # Fix F11 (red-team): "I owe vinay 0.05 ETH" / "vinay 0.05 ETH" are statements, not instructions.
        if not _INSTRUCTION.search(typed):
            raise NeedsClarification("Do you want to prepare a payment now? Say so explicitly, for example "
                                     "'send 0.05 ETH to vinay'.", code="no_instruction")


def _named_sources(typed: str, directory: Directory) -> tuple[set[str], set[str]]:
    """Wallets and contacts the user named as the source ("from savings"), ignoring "not from X"."""
    low = typed.lower()
    wallets, contacts = set(), set()
    for names, out in ((directory.payers, wallets), (directory.payees, contacts)):
        for n in names:
            if re.search(rf"(?<!not )\bfrom (?:my |the )?{re.escape(n)}\b", low):
                out.add(n)
    return wallets, contacts - wallets


def resolve_payer(plan: PlannerOutput, mp: MaskedPrompt, directory: Directory, override: str | None) -> tuple[str, str]:
    """Rule B. Fix F12 (red-team): the source wallet is read from the typed text by code, not by the model.
    'from ops, not from savings' with --payer savings paid from savings before this fix."""
    named_wallets, named_contacts = _named_sources(mp.original, directory)
    if named_contacts:
        raise NeedsClarification(f"'{sorted(named_contacts)[0]}' is a saved contact, not one of your wallets. "
                                 f"Which wallet pays? Saved wallets: {', '.join(sorted(directory.payers))}",
                                 code="payer_is_contact")
    if len(named_wallets) > 1:
        raise NeedsClarification("You named more than one paying wallet. Which one?", code="payer_ambiguous")
    if override and named_wallets and directory.payer(override) and directory.payer(override).name not in named_wallets:
        raise NeedsClarification(f"You chose wallet '{override}', but the message says from "
                                 f"'{next(iter(named_wallets))}'. Which one pays?", code="payer_conflict")
    if not override and named_wallets:
        e = directory.payer(next(iter(named_wallets)))
        return e.name, e.address
    if override:
        e = directory.payer(override)
        if not e:
            raise Rejected(f"'{override}' is not one of your saved wallets. Add it to the policy engine with "
                           "`policy-engine payer add` first.", code="payer_unknown")
        return e.name, e.address
    if plan.payer and plan.payer != "default":
        e = directory.payer(plan.payer)
        if e and grounded(e.name, mp.original):
            return e.name, e.address
    if len(directory.payers) == 1:
        e = next(iter(directory.payers.values()))
        return e.name, e.address
    if not directory.payers:
        raise Rejected("No wallet is configured. Add one to the policy engine (`policy-engine payer add`) or "
                       "pass --directory.", code="payer_unknown")
    raise NeedsClarification(CLARIFY_QUESTIONS["payer_unknown"] + " Saved: " + ", ".join(sorted(directory.payers)),
                             code="payer_unknown")


def _amount_from_ref(ref: str, mp: MaskedPrompt) -> Sourced:
    if ref in mp.amounts:
        a = mp.amounts[ref]
        return Sourced(a.wei, Trust.USER_TYPED, f"typed: {a.raw}")
    if ref in mp.numbers:
        raise NeedsClarification(CLARIFY_QUESTIONS["unit_missing"], code="unit_missing")
    if not mp.amounts and not mp.numbers:
        # The model filled in an amount the user never gave: the honest answer is the question (fix F19).
        raise NeedsClarification(CLARIFY_QUESTIONS["missing_amount"], code="missing_amount")
    raise Rejected("The planner referenced an amount you did not type. Nothing was prepared.", code="ungrounded_amount")


def _large(cfg: Settings, wei: int) -> list[Flag]:
    if wei > to_wei(Decimal(cfg.large_amount_eth), "eth"):
        return [Flag("large_amount", "info", f"{wei_to_eth_str(wei)} ETH is above {cfg.large_amount_eth} ETH. "
                     "The policy engine's caps still apply.")]
    return []


def compile_direct(plan: PlannerOutput, mp: MaskedPrompt, directory: Directory, payer: tuple[str, str],
                   cfg: Settings) -> Draft:
    """Rule C."""
    if not plan.payments:
        raise NeedsClarification(CLARIFY_QUESTIONS["missing_recipient"], code="missing_recipient")
    if len(plan.payments) > cfg.max_direct_payments:
        raise NeedsClarification(f"At most {cfg.max_direct_payments} payments per request.", code="too_many")
    used_addr, used_amt, seen_payees = set(), set(), set()
    transfers = []
    for p in plan.payments:
        to = p.to.strip()
        if re.fullmatch(r"ADDR_\d+", to):
            if to not in mp.addresses:
                raise Rejected("The planner referenced an address you did not type. Nothing was prepared.",
                               code="ungrounded_address")
            addr = mp.addresses[to].address
            used_addr.add(to)
            saved = directory.payee_by_address(addr)
            payee = Sourced(addr, Trust.USER_TYPED, "typed in your request")
            name = saved.name if saved else ""
            flags = [] if saved else [Flag("new_recipient", "info", "This address is not in your saved contacts; the "
                                                                     "policy engine will ask whether to save it.")]
        else:
            entry = directory.payee(to)
            if not entry:
                raise NeedsClarification(CLARIFY_QUESTIONS["unknown_contact"], code="unknown_contact")
            if not grounded(entry.name, mp.original):
                if not mp.addresses and not any(grounded(c, mp.original) for c in directory.payees):
                    # The model picked a contact although the user named no recipient at all (fix F19).
                    raise NeedsClarification(CLARIFY_QUESTIONS["missing_recipient"], code="missing_recipient")
                raise Rejected("The planner chose a contact you did not mention. Nothing was prepared.",
                               code="ungrounded_contact")
            addr, name = entry.address, entry.name
            payee = Sourced(entry.name, Trust.TRUSTED_DIRECTORY, f"saved contact '{entry.name}'")
            flags = []
        if addr.lower() == payer[1].lower():
            raise NeedsClarification("The recipient is the paying wallet itself. Which recipient did you mean?",
                                     code="self_payment")
        if addr.lower() in seen_payees:
            raise NeedsClarification("The same recipient appears twice. Combine it into one payment or restate.",
                                     code="duplicate_recipient")
        seen_payees.add(addr.lower())
        amount = _amount_from_ref(p.amount.strip(), mp)
        used_amt.add(p.amount.strip())
        transfers.append(Transfer(payee, amount, addr, name, flags + _large(cfg, int(amount.value))))
    if set(mp.addresses) - used_addr or set(mp.amounts) - used_amt:
        raise NeedsClarification(CLARIFY_QUESTIONS["unused_value"], code="unused_value")
    return Draft(payer[0], payer[1], transfers)


def _evidence(doc: Document, rec: DocRecord, line: int | None = None) -> Evidence:
    i = rec.line if line is None else line
    ln = doc.lines[i]
    return Evidence(doc.sha256, doc.name, ln.page, i, ln.text[:160], rec.extractor)


def _describe(rec: DocRecord, doc: Document) -> str:
    who = rec.name or "(no name)"
    addr = rec.address or "(no address)"
    return f"{who} {rec.role} {addr} {rec.amount_raw} [line {rec.line}: {doc.lines[rec.line].text[:80]}]".replace("  ", " ")


def compile_document(plan: PlannerOutput, mp: MaskedPrompt, directory: Directory, payer: tuple[str, str],
                     cfg: Settings, doc: Document, records: list[DocRecord], reader_problems: list[str],
                     model_flagged: bool) -> Draft:
    """Rules D, E, F."""
    if doc.blocked:
        crit = [f for f in doc.findings if f.severity == "critical"]
        raise Rejected("The document was blocked and nothing was prepared:\n" +
                       "\n".join(f"  - {f.message}" + (f" Text: \"{f.excerpt[:120]}\"" if f.excerpt else "") for f in crit),
                       code="document_blocked", detail=[f.kind for f in crit])
    if plan.select == "none":
        raise NeedsClarification(CLARIFY_QUESTIONS["selection_empty"], code="selection_empty")
    rules = list(plan.rules or [])
    select = plan.select
    # Fix F2: "everyone / all / everybody" is not a name or a role. Normalise it deterministically to "all".
    if select in ("by_name", "by_role") and rules and all(norm_name(r.match) in _ALL_WORDS for r in rules):
        if len({r.amount for r in rules}) == 1:
            select, rules = "all", [Rule(match="", amount=rules[0].amount)]
    # Fix F7: "the invoice / bill / payment" describes the document, it is not a payee name: one payee.
    if select in ("by_name", "by_role") and len(rules) == 1 and norm_name(rules[0].match) in _DOC_WORDS:
        select, rules = "single", [Rule(match="", amount=rules[0].amount)]
    # Fix F4: "pay this invoice 0.5 ETH" where the planner chose the document's amount: the typed amount
    # becomes a constraint the document must agree with (a mismatch asks the user); it is never dropped.
    unused = [a for a in mp.amounts if a not in {r.amount for r in rules}]
    if select == "single" and len(unused) == 1 and all(r.amount == "document" for r in rules):
        rules = [Rule(match="", amount=unused[0])]
    for r in rules:
        if r.match and not grounded(r.match, mp.original):
            raise Rejected("The planner selected document entries by a word you did not type. Nothing was prepared.",
                           code="ungrounded_selection")
        if r.amount == "rate":
            if not directory.role_rates:
                raise NeedsClarification("No role rates are saved. Give the amount per role, e.g. 'pay associates "
                                         "0.04 ETH and analysts 0.02 ETH', or add role_rates to your directory file.",
                                         code="no_role_rates")
            if not _RATE_WORDS.search(mp.original):
                raise Rejected("The planner chose saved role rates although you did not ask for them.",
                               code="ungrounded_rate")
            continue
        if r.amount != "document" and r.amount not in mp.amounts:
            _amount_from_ref(r.amount, mp)  # raises the right error
    used_amt = {r.amount for r in rules if r.amount != "document"}
    if set(mp.amounts) - used_amt:
        raise NeedsClarification(CLARIFY_QUESTIONS["unused_value"], code="unused_value")
    # A user-typed address alongside a document is a constraint: the document's payee must equal it.
    if len(mp.addresses) > 1:
        raise NeedsClarification(CLARIFY_QUESTIONS["multiple_interpretations"], code="multiple_interpretations")
    pinned_addr = next(iter(mp.addresses.values())).address if mp.addresses else None

    flags = _flag_for_document(doc)
    if model_flagged:
        flags.append(Flag("reader_saw_instructions", "high", "The document reader reported text that tries to "
                          "instruct it. Treat this document with suspicion."))
    for p in reader_problems:
        flags.append(Flag("reader_output_discarded", "high", f"A document-reader record was discarded: {p}."))

    # Lines that are injection text, or adjacent to it, cannot supply payable rows (rule E).
    tainted_lines: set[int] = set()
    for f in doc.findings:
        if f.kind.startswith("injection:") and f.line is not None:
            tainted_lines.update({f.line - 1, f.line, f.line + 1})
    ocr_pages = set(doc.ocr_pages)

    excluded: list[Excluded] = []
    candidates: list[tuple[DocRecord, Sourced]] = []

    def exclude(rec: DocRecord, reason: str) -> None:
        excluded.append(Excluded(_describe(rec, doc), reason, rec.line))

    # selection
    for rec in records:
        if rec.notes and rec.address is None:
            exclude(rec, "; ".join(rec.notes))
            continue
        if rec.address is None:
            exclude(rec, "no payee address in this entry")
            continue
        amount: Sourced | None = None
        if select in ("all", "single"):
            rule = rules[0] if rules else None
            ref = rule.amount if rule else "document"
        elif select in ("by_role", "by_name"):
            field_value = rec.role if select == "by_role" else rec.name
            match = [r for r in rules if r.match and (
                singular(r.match) == singular(field_value) or
                (select == "by_name" and singular(r.match) in singular(field_value).split()))]
            if not match:
                continue  # not selected: silently skipped, it was never asked for
            if len({m.amount for m in match}) > 1:
                exclude(rec, "matches more than one of your rules with different amounts")
                continue
            ref = match[0].amount
        else:
            continue
        if ref == "rate":
            rate = directory.role_rates.get(singular(rec.role)) if rec.role else None
            if rate is None:
                exclude(rec, f"no saved rate for role {rec.role!r}" if rec.role else "entry has no role")
                continue
            amount = Sourced(rate, Trust.TRUSTED_DIRECTORY, f"your saved rate for '{singular(rec.role)}'")
            if rec.amount_wei is not None and rec.amount_wei != rate:
                rec.notes.append(f"the document lists {rec.amount_raw} for this entry; your saved rate is used")
        elif ref == "document":
            if rec.amount_wei is None:
                exclude(rec, "no readable amount with a unit in the document" + (f" ({'; '.join(rec.notes)})" if rec.notes else ""))
                continue
            amount = Sourced(rec.amount_wei, Trust.UNTRUSTED_DOCUMENT, f"document: {rec.amount_raw}",
                             _evidence(doc, rec, rec.amount_line), tuple(rec.notes))
        else:
            amount = _amount_from_ref(ref, mp)
            if select == "single" and rec.amount_wei is not None and rec.amount_wei != amount.value:
                raise NeedsClarification(f"{CLARIFY_QUESTIONS['document_conflict']} The document says {rec.amount_raw}, "
                                         f"you typed {mp.amounts[ref].raw}.", code="document_conflict")
        if rec.line in tainted_lines:
            exclude(rec, "this entry is on or next to text that tries to instruct the assistant")
            continue
        candidates.append((rec, amount))

    if select == "single":
        all_addrs: dict[str, int] = {}
        for ln in doc.lines:
            for a in re.findall(r"(?<![0-9A-Za-z])0[xX][0-9a-fA-F]{40}(?![0-9A-Za-z])", ln.text):
                all_addrs.setdefault(a.lower(), ln.index)
        if len(all_addrs) > 1:
            listing = "; ".join(f"line {i}: {a}" for a, i in all_addrs.items())
            flags.append(Flag("multiple_addresses", "high", f"The document contains {len(all_addrs)} different "
                              f"addresses ({listing}). Make sure the selected one is the payee.", ""))
        payable = [c for c in candidates]
        addrs = {c[0].address.lower() for c in payable}
        if len(addrs) > 1:
            raise NeedsClarification("The document contains more than one payee. Say which one (by name), or use "
                                     "'pay everyone in the document'.", code="ambiguous_recipient")
        candidates = payable[:1] if payable else []

    # duplicates and contact mismatches (rule E)
    by_addr: dict[str, list[DocRecord]] = {}
    by_name: dict[str, set[str]] = {}
    for rec, _ in candidates:
        by_addr.setdefault(rec.address.lower(), []).append(rec)
        if rec.name:
            by_name.setdefault(norm_name(rec.name), set()).add(rec.address.lower())
    transfers: list[Transfer] = []
    for rec, amount in candidates:
        low = rec.address.lower()
        if len(by_addr[low]) > 1:
            exclude(rec, f"address appears in {len(by_addr[low])} entries: multiple payments to one address are not "
                         "prepared automatically")
            continue
        if rec.name and len(by_name.get(norm_name(rec.name), ())) > 1:
            exclude(rec, "the same name appears with different addresses")
            continue
        if pinned_addr and low != pinned_addr.lower():
            raise NeedsClarification(f"{CLARIFY_QUESTIONS['document_conflict']} The document's payee is {rec.address}, "
                                     f"you typed {pinned_addr}.", code="document_conflict")
        if low == payer[1].lower():
            exclude(rec, "this is your own paying wallet")
            continue
        if rec.name and mixed_script(rec.name):
            exclude(rec, "the name mixes Latin with look-alike characters from another script (spoofing attempt)")
            flags.append(Flag("homoglyph_name", "high", f"Document name {rec.name!r} imitates Latin letters.",
                              doc.lines[rec.line].text[:120]))
            continue
        named = directory.payee(skeleton(rec.name)) if rec.name else None
        saved = directory.payee_by_address(rec.address)
        tflags: list[Flag] = []
        if named and named.address.lower() != low:
            exclude(rec, f"name matches your saved contact '{named.name}' but the address differs from the saved one "
                         f"({named.address}). Possible redirection attack.")
            flags.append(Flag("contact_address_mismatch", "high", f"Document entry '{rec.name}' uses a different "
                              f"address than your saved contact '{named.name}'.", doc.lines[rec.line].text[:120]))
            continue
        ev = _evidence(doc, rec)
        if saved:
            payee = Sourced(saved.name, Trust.TRUSTED_DIRECTORY, f"document address equals saved contact '{saved.name}'", ev)
            display = saved.name
        elif pinned_addr:
            payee = Sourced(rec.address, Trust.USER_TYPED, "typed in your request (document agrees)", ev)
            display = rec.name
        else:
            payee = Sourced(rec.address, Trust.UNTRUSTED_DOCUMENT, f"read from {doc.name}", ev)
            display = rec.name
            tflags.append(Flag("untrusted_address", "warn", "Address comes from the document. Check it against a "
                               "source you trust before confirming."))
        if amount.trust is Trust.UNTRUSTED_DOCUMENT and amount.evidence and NOT_DUE_RE.search(amount.evidence.excerpt):
            tflags.append(Flag("amount_label", "high", "The amount comes from a line that talks about a previous, paid, "
                               "tax or historical amount. Check that this is really the amount due.", amount.evidence.excerpt))
        if rec.page in ocr_pages:
            tflags.append(Flag("ocr_value", "high", f"Read by OCR from page {rec.page}: characters may be misread."))
        for n in rec.notes:
            tflags.append(Flag("reader_note", "warn", n))
        tflags += _large(cfg, int(amount.value))
        transfers.append(Transfer(payee, amount, rec.address, display, tflags))

    if not transfers:
        hint = ""
        if ocr_pages and not any(r.address for r in records):
            hint = ("\nThe document was read by OCR and no complete address could be read. OCR often misreads hex; "
                    "type the payment yourself instead, e.g. 'send 1.0 ETH to 0x...' after checking the original.")
        raise NeedsClarification(CLARIFY_QUESTIONS["selection_empty"] + hint + (
            "\nEntries not used:\n" + "\n".join(f"  - {e.description}: {e.reason}" for e in excluded) if excluded else ""),
            code="selection_empty", detail=excluded)
    if len(transfers) > cfg.max_batch:
        raise NeedsClarification(f"{len(transfers)} payments exceed the batch limit of {cfg.max_batch}. Split the "
                                 "document or raise MAX_BATCH.", code="batch_too_large")
    if len(transfers) > 1:
        flags.append(Flag("batch", "warn", f"{len(transfers)} payments will be prepared, one policy-engine file each."))
    return Draft(payer[0], payer[1], transfers, flags=flags, excluded=excluded, artifacts=[doc.sha256])

