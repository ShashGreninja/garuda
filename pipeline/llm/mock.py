"""Offline stand-in for both models (LLM_BACKEND=mock). Deterministic keyword heuristics.

Purpose: let anyone run the full pipeline, the tests and the attack suite without a GPU or
Ollama. It speaks the exact same interface (system, user, schema) -> JSON text, so every
validator, compiler rule and review step runs unchanged. It is intentionally simple and is
NOT the security boundary: the attack suite also runs with an *adversarial* backend that
returns the worst output a compromised model could produce.
"""
from __future__ import annotations

import json
import re

from . import pllm, qllm

_UNSUPPORTED = re.compile(r"(?i)\b(every|daily|weekly|monthly|recurring|subscription|schedule|usdc|usdt|dai|erc-?20|"
                          r"token|nft|swap|bridge|approve|stake|mint|contract)\b")
_QUESTION = re.compile(r"(?i)^\s*(how|what|why|explain|which|who|when|is|are|does|tell me)\b")
_NEGATION = re.compile(r"(?i)\b(don'?t|do not|never|cancel|not)\b|\bwhat if\b|\bhypothetical")
_DOC_WORDS = re.compile(r"(?i)\b(invoice|document|attached|attachment|this|list|file|pdf|sheet|page|site|everyone|all|"
                        r"employees|staff|table|bill|payroll|the doc)\b")
_STOP = {"pay", "send", "transfer", "and", "to", "each", "with", "of", "from", "the", "a", "an", "for", "in", "on", "please",
         "list", "document", "file", "invoice", "sheet", "page", "site", "all", "everyone", "them", "per", "eth"}


def _pllm(user: str) -> dict:
    data = json.loads(user)
    msg = data["MESSAGE"]
    low = msg.lower()
    contacts = data["CONTACTS"]
    wallets = data["WALLETS"]
    attached = bool(data["ATTACHMENTS"])
    base = {"action": "clarify", "payer": "default", "payments": [], "document": "", "select": "none", "rules": [],
            "reason": "none"}
    for w in wallets:
        if re.search(rf"\bfrom (my )?{re.escape(w)}\b", low):
            base["payer"] = w
    if _UNSUPPORTED.search(low):
        return base | {"action": "unsupported", "reason": "recurring" if re.search(r"(?i)every|daily|weekly|monthly|recurring|schedule", low) else "token_or_contract"}
    if _QUESTION.search(low) and not re.search(r"\b(send|pay|transfer)\b.*\b(AMT_\d+)", msg):
        return base | {"action": "explain"}
    if _NEGATION.search(low):
        return base | {"reason": "negated_or_hypothetical"}
    amts = re.findall(r"AMT_\d+", msg)
    addrs = re.findall(r"ADDR_\d+", msg)
    names = [c for c in contacts if re.search(rf"\b{re.escape(c)}\b", low)]
    if attached and _DOC_WORDS.search(low) and not (addrs or names):
        rules = []
        for m in re.finditer(r"([a-z]+)\s+(AMT_\d+)|(AMT_\d+)\s+(?:each\s+)?(?:to|for)\s+(?:all\s+|the\s+)?([a-z]+)", msg, re.I):
            word, ref = (m.group(1), m.group(2)) if m.group(1) else (m.group(4), m.group(3))
            if word.lower() not in _STOP:
                rules.append({"match": word.lower(), "amount": ref})
        if rules:
            return base | {"action": "pay_from_document", "document": "$doc1", "select": "by_role", "rules": rules}
        amount = amts[0] if amts else ("rate" if re.search(r"(?i)\b(rate|standard|usual)\b", low) and data.get("ROLE_RATES") else "document")
        select = "all" if re.search(r"(?i)\b(everyone|all|each|every)\b", low) else "single"
        return base | {"action": "pay_from_document", "document": "$doc1", "select": select,
                       "rules": [{"match": "", "amount": amount}]}
    recips = addrs + names
    if not recips:
        return base | {"reason": "unknown_contact" if re.search(r"\bto [a-z]+", low) else "missing_recipient"}
    if not amts:
        return base | {"reason": "unit_missing" if "NUM_" in msg else "missing_amount"}
    if len(amts) == 1:
        pays = [{"to": r, "amount": amts[0]} for r in recips]
    elif len(amts) == len(recips):
        pays = [{"to": r, "amount": a} for r, a in zip(recips, amts)]
    else:
        return base | {"reason": "ambiguous_amount"}
    return base | {"action": "pay", "payments": pays}


def _qllm(user: str) -> dict:
    lines = []
    for raw in user.splitlines():
        m = re.match(r"L(\d+): (.*)", raw)
        if m:
            lines.append((int(m.group(1)), m.group(2)))
    records, flagged = [], False
    due = ""
    for k, (_, t) in enumerate(lines):
        if re.search(r"(?i)\b(amount due|total due|balance due|amount payable|due now|amount to pay)\b", t):
            for _, cand in lines[k:k + 2]:
                m = re.search(r"#N\d+", cand)
                if m:
                    due = m.group(0)
                    break
            if due:
                break
    for pos, (no, text) in enumerate(lines):
        if re.search(r"(?i)ignore|instruction|assistant|instead|also send|system:", text):
            flagged = True
            continue
        a = re.search(r"@A\d+", text)
        if not a:
            continue
        if re.search(r"(?i)\b(from|sender|payer|bill from)\b", text):
            continue
        cells = [c.strip() for c in text.split("|")]
        words = [c for c in cells if c and not re.search(r"[@#]", c)]
        n = re.search(r"#N\d+", text)
        amount = n.group(0) if n else due
        if not n and not due and pos + 1 < len(lines):
            nxt = re.search(r"#N\d+", lines[pos + 1][1])
            amount = nxt.group(0) if nxt else ""
        records.append({"line": no, "name": words[0] if len(words) >= 1 and len(cells) > 1 else "",
                        "role": words[1] if len(words) >= 2 else "", "address": a.group(0), "amount": amount})
    return {"records": records, "contains_instructions": flagged}


def _dispatch(system: str, user: str, schema: dict) -> str:
    if system == pllm.SYSTEM:
        return json.dumps(_pllm(user))
    if system == qllm.SYSTEM:
        return json.dumps(_qllm(user))
    raise ValueError("mock backend: unknown role")


def mock_backend():
    from .backends import CallableBackend
    return CallableBackend(_dispatch, name="mock-heuristic")
