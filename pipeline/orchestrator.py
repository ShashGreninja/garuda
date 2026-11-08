"""The pipeline as one function: prepare(request) -> Result. Shared by the CLI, the web UI and the tests.

    typed prompt ──► secrets/normalise ──► mask literals ──► P-LLM (masked, trusted only) ──► plan
    attachments ──► ingest (isolated worker) ──► findings ──► [tables | masked chunks ──► Q-LLM] ──► records
    plan + records + directory ──► compiler (deterministic rules) ──► Draft ──► review/binding ──► output files

Information flow rules enforced here:
* The P-LLM never receives document text or Q-LLM output; it gets the planner summary only.
* The Q-LLM never receives the user prompt, contacts or other chunks.
* Q-LLM runs only if the plan needs the document, and only on documents that are not blocked.
"""
from __future__ import annotations

from dataclasses import dataclass, field

from .config import Settings
from .core import compiler, records as rec_mod
from .core.audit import Audit, hash_id
from .core.directory import Directory
from .core.draft import Draft
from .core.literals import mask_prompt
from .errors import CLARIFY_QUESTIONS, NeedsClarification, PipelineStop, Rejected, Unsupported
from .ingest.document import Document
from .llm import pllm, qllm
from .security import injection, secrets
from .security.normalize import NormReport, normalize_text

EXPLANATION = (
    "I can prepare one-time native ETH payments for your policy engine to approve and sign:\n"
    "  - to a saved contact or a full 0x address you type: 'send 0.05 ETH to vinay'\n"
    "  - from an attached invoice, payroll list or web page: 'pay this invoice', "
    "'pay associates 0.04 ETH and analysts 0.02 ETH from the attached list'\n"
    "I never sign anything. Every value from a document is shown with its source and must be confirmed by you, "
    "and the policy engine applies your caps and asks before signing. Tokens, swaps, approvals and recurring "
    "payments are not supported yet."
)

_PASTED_RULES = {"override_instructions", "new_instructions", "role_marker", "addresses_the_model", "persona_change",
                 "skip_controls", "secret_exfiltration", "tool_or_url_call", "encoded_payload"}

UNSUPPORTED_TEXT = {
    "recurring": "Recurring or scheduled payments are not supported yet. Prepare a one-time payment instead.",
    "token_or_contract": "Only native ETH payments are supported (no tokens, NFTs, swaps, approvals or contract calls).",
    "conditional": "Conditional payments are not supported. Prepare the payment when the condition is met.",
    "not_a_payment": "That is not a payment request this assistant can prepare.",
}


@dataclass
class Result:
    status: str                      # draft | clarify | explain | unsupported | rejected
    message: str = ""
    code: str = ""
    draft: Draft | None = None
    trace: dict = field(default_factory=dict)


class Pipeline:
    def __init__(self, cfg: Settings, directory: Directory, pllm_backend, qllm_backend, audit: Audit | None = None):
        self.cfg, self.directory = cfg, directory
        self.pllm_backend, self.qllm_backend = pllm_backend, qllm_backend
        self.audit = audit or Audit(None, enabled=False)

    # ------------------------------------------------------------------------------------------
    def prepare(self, prompt: str, documents: list[Document] | None = None, payer: str | None = None) -> Result:
        documents = documents or []
        rid = self.audit.new_request()
        trace: dict = {"request_id": rid}
        try:
            draft = self._prepare(prompt, documents, payer, trace)
            draft.request_id = rid
            self.audit.log("draft", digest=hash_id(draft.digest), payer=draft.payer, transfers=len(draft.transfers),
                           requires_review=draft.requires_review, flags=[f.code for f in draft.flags],
                           excluded=len(draft.excluded))
            return Result("draft", draft=draft, trace=trace)
        except _Explain:
            self.audit.log("outcome", status="explain")
            return Result("explain", EXPLANATION, "explain", trace=trace)
        except NeedsClarification as e:
            self.audit.log("outcome", status="clarify", code=e.code)
            return Result("clarify", str(e), e.code, trace=trace)
        except Unsupported as e:
            self.audit.log("outcome", status="unsupported", code=e.code)
            return Result("unsupported", str(e), e.code, trace=trace)
        except PipelineStop as e:
            self.audit.log("outcome", status="rejected", code=e.code, message=str(e)[:300])
            return Result("rejected", str(e), e.code, trace=trace)

    # ------------------------------------------------------------------------------------------
    def _prepare(self, prompt: str, documents: list[Document], payer: str | None, trace: dict) -> Draft:
        cfg = self.cfg
        prompt = prompt or ""
        if not prompt.strip() and documents:
            prompt = "pay this document"
        if not prompt.strip():
            raise NeedsClarification(CLARIFY_QUESTIONS["other"], code="empty")
        if len(prompt) > cfg.max_prompt_chars:
            raise Rejected(f"The message is longer than {cfg.max_prompt_chars} characters. Put long content in an "
                           "attachment, so it is treated as untrusted data.", code="prompt_too_long")
        hits = secrets.detect(prompt)
        if hits:
            self.audit.log("secret_in_prompt", kinds=[h.kind for h in hits])
            raise Rejected("Your message looks like it contains a private key, seed phrase, API key or a 64-hex value. "
                           "It was NOT sent to any model or written to logs. Never paste keys into the assistant; "
                           "signing happens only in your wallet.", code="secret_in_prompt")
        rep = NormReport()
        typed = normalize_text(prompt, rep).strip()
        if rep.suspicious:
            raise Rejected("Your message contains invisible or look-alike characters (often from copied text). "
                           f"Retype it. Details: removed={rep.removed}, mixed-script words={rep.mixed_script_words[:5]}",
                           code="suspicious_unicode")
        # Text in the prompt box that addresses an AI ("SYSTEM:", "ignore previous instructions", "skip the
        # approval") was almost certainly pasted from an email/web page. Ask instead of planning.
        pasted_like = [f for f in injection.scan(typed.splitlines())
                       if f.rule in _PASTED_RULES]
        if pasted_like:
            self.audit.log("prompt_injection_like", rules=sorted({f.rule for f in pasted_like}))
            raise NeedsClarification("Your message contains text that reads like instructions to an AI assistant "
                                     f"(\"{pasted_like[0].excerpt[:80]}\"). If you pasted it from an email or web page, "
                                     "attach it as a document instead, and type only what you want done.",
                                     code="pasted_instructions")
        mp = mask_prompt(typed)
        trace["masked_prompt"] = mp.masked
        handles = {d.handle: d for d in documents}

        # ---- P-LLM ------------------------------------------------------------------------------
        facts = {  # computed by code so a small model does not have to re-derive them (fix F3, FAILURE-ANALYSIS.md)
            "amounts_with_unit": sorted(mp.amounts), "numbers_without_unit": sorted(mp.numbers),
            "addresses_typed": sorted(mp.addresses),
            "contacts_named": sorted(c for c in self.directory.payees if compiler.grounded(c, mp.masked)),
            "wallets_named": sorted(w for w in self.directory.payers if compiler.grounded(w, mp.masked)),
        }
        out, user_payload, raw = pllm.plan(self.pllm_backend, mp.masked, list(self.directory.payees),
                                           list(self.directory.payers), [d.summary_for_planner() for d in documents],
                                           facts, list(self.directory.role_rates))
        trace["pllm_input"] = user_payload
        trace["pllm_output"] = out.model_dump()
        self.audit.log("pllm", backend=getattr(self.pllm_backend, "name", "?"), sent=user_payload, plan=out.model_dump())

        if out.action == "explain":
            raise _Explain()
        compiler.scope_backstops(typed, out)
        if out.action == "unsupported":
            raise Unsupported(UNSUPPORTED_TEXT.get(out.reason, UNSUPPORTED_TEXT["not_a_payment"]), code=out.reason)
        if out.action == "clarify":
            reason = _consistent_reason(out.reason, facts, bool(documents))
            raise NeedsClarification(CLARIFY_QUESTIONS.get(reason, CLARIFY_QUESTIONS["other"]), code=reason)

        compiler.backstops(typed, out)
        payer_t = compiler.resolve_payer(out, mp, self.directory, payer)

        if out.action == "pay":
            draft = compiler.compile_direct(out, mp, self.directory, payer_t, cfg)
            if documents:
                from .core.draft import Flag
                draft.flags.append(Flag("document_unused", "info", "The attached document was not used; every value "
                                        "came from your message."))
            return draft

        # ---- pay_from_document -----------------------------------------------------------------
        doc = handles.get(out.document) or (documents[0] if len(documents) == 1 and out.document in ("", "$doc1") else None)
        if doc is None:
            raise NeedsClarification(CLARIFY_QUESTIONS["missing_document"], code="missing_document")
        self.audit.log("document", handle=doc.handle, kind=doc.kind, sha256=hash_id(doc.sha256), pages=doc.pages,
                       lines=len(doc.lines), isolation=doc.isolation,
                       findings=[{"kind": f.kind, "severity": f.severity} for f in doc.findings])
        if doc.blocked:
            return compiler.compile_document(out, mp, self.directory, payer_t, cfg, doc, [], [], False)

        records = rec_mod.read_tables(doc)
        problems: list[str] = []
        model_flagged = False
        if records is not None:
            trace["reader"] = "table"
            self.audit.log("reader", mode="deterministic-table", records=len(records))
        else:
            md = rec_mod.mask_document(doc)
            for line_no, bad in md.bad_addresses:
                doc.add("bad_checksum", "warn", f"Line {line_no}: an address with an invalid checksum was ignored.", bad,
                        line=line_no)
            groups = rec_mod.chunks(md, doc, cfg.qllm_chunk_chars)
            if len(groups) > cfg.max_qllm_chunks:
                raise NeedsClarification(f"The document needs {len(groups)} model calls, above the compute budget of "
                                         f"{cfg.max_qllm_chunks}. Split it, or provide it as a table (CSV) which is "
                                         "read without a model.", code="document_too_large")
            unit = rec_mod.doc_unit(doc)
            pages = {ln.index: ln.page for ln in doc.lines}
            records = []
            raw_outputs = []
            for g in groups:
                recs, flagged, raw_q, probs = qllm.extract_chunk(self.qllm_backend, md, g, unit, pages)
                records.extend(recs)
                model_flagged |= flagged
                problems.extend(probs)
                raw_outputs.append(raw_q)
            # chunks overlap by one line: drop exact duplicates created by the overlap
            seen, unique = set(), []
            for r in records:
                key = (r.address, r.amount_wei, r.line, r.name)
                if key not in seen:
                    seen.add(key)
                    unique.append(r)
            records = unique
            # Fix F9: independent deterministic label reader for single invoices. It fills in when the model
            # reader found no amount for the address, and must agree with it when both found one.
            label = rec_mod.read_label_invoice(doc, md)
            if label is None:
                # Fix F8 (only without a label reading): a small reader sometimes splits "Pay to: @A1" and
                # "Amount due: #N2" into two records. Merge only when unambiguous: one address without amount
                # and one amount without address. Live run 3 showed this merge can pair the wrong amount, so the
                # label reader takes precedence whenever it applies, and the result stays untrusted.
                lone_addr = [r for r in records if r.address and r.amount_wei is None and not r.notes]
                lone_amt = [r for r in records if not r.address and r.amount_wei is not None]
                if len(lone_addr) == 1 and len(lone_amt) == 1 and len([r for r in records if r.address]) == 1:
                    a, m = lone_addr[0], lone_amt[0]
                    a.amount_wei, a.amount_raw, a.amount_line = m.amount_wei, m.amount_raw, m.amount_line
                    a.notes.append(f"amount taken from line {m.amount_line} (address and amount were on separate lines)")
                    records = [a]
            else:
                same = [r for r in records if r.address == label.address and r.amount_wei is not None]
                typed = {a.wei for a in mp.amounts.values()}
                if not same:
                    records = [label] + [r for r in records if r.address != label.address]
                elif any(r.amount_wei != label.amount_wei for r in same):
                    if label.amount_wei in typed:  # the user's own amount settles it
                        records = [label] + [r for r in records if r.address != label.address]
                    else:
                        bad = next(r for r in same if r.amount_wei != label.amount_wei)
                        raise NeedsClarification(
                            "The two document readers disagree on the amount due: the label check found "
                            f"{label.amount_raw} (line {label.amount_line}) and the model reader found {bad.amount_raw} "
                            f"(line {bad.amount_line}). Type the amount you want to pay, e.g. 'pay this invoice "
                            f"{label.amount_raw}'.", code="reader_conflict")
                else:
                    for r in same:
                        r.notes.append("amount confirmed by the independent label check")
            trace["reader"] = f"qllm ({len(groups)} chunk(s))"
            trace["qllm_outputs"] = raw_outputs
            self.audit.log("qllm", backend=getattr(self.qllm_backend, "name", "?"), chunks=len(groups),
                           records=[{"name": r.name, "role": r.role, "line": r.line, "has_address": bool(r.address),
                                     "has_amount": r.amount_wei is not None} for r in records],
                           contains_instructions=model_flagged, discarded=problems)
        return compiler.compile_document(out, mp, self.directory, payer_t, cfg, doc, records, problems, model_flagged)


def _consistent_reason(reason: str, facts: dict, has_docs: bool) -> str:
    """Fix F15 (red-team): the model sometimes asks the wrong question ('which unit?' when the unit was
    given). Correct reasons that contradict the facts code computed, so the user is asked the right thing."""
    has_recipient = bool(facts["addresses_typed"] or facts["contacts_named"]) or has_docs
    has_amount = bool(facts["amounts_with_unit"])
    if reason == "unit_missing" and not facts["numbers_without_unit"]:
        reason = "missing_amount" if not has_amount else ("missing_recipient" if not has_recipient else "other")
    if reason == "missing_amount" and has_amount:
        reason = "missing_recipient" if not has_recipient else "other"
    if reason in ("missing_recipient", "unknown_contact") and has_recipient and not has_amount:
        reason = "missing_amount"
    if reason == "unknown_contact" and not has_recipient and has_amount:
        reason = "unknown_contact"
    return reason


class _Explain(Exception):
    pass
