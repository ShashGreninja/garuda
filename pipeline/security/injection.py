"""Prompt-injection detection for untrusted content. A risk signal, never an allow decision.

Why it is a signal and not the defence: classifiers (rules or transformers) miss
paraphrases, other languages, OCR noise and adaptive attacks, and they false-positive
on ordinary invoices ("Please pay to the address below"). So the guarantees of the
pipeline never depend on this score. Instead:

  * The Q-LLM cannot emit an address or amount at all (values are masked to refs),
    so an injection cannot rewrite one. It can at most mis-associate refs.
  * Every document-derived value stays UNTRUSTED until the user binds it.
  * The compiler enforces caps on count, duplicates, contact mismatches, conflicts.

What the signal changes:
  * Any finding adds a flag shown in review and forces the high-friction review.
  * A record whose evidence line is part of, or adjacent to, a flagged line is
    EXCLUDED from the draft (the user sees it, but it is not payable from this run).
  * "critical" findings (instruction aimed at the model/agent that also carries an
    address or amount, or hidden text with payment data) block the whole document.

Detectors:
  * HeuristicDetector: always on, no dependencies, explainable (reports the rule).
  * TransformerDetector: optional, loaded from a local directory (PROMPT_GUARD_MODEL_DIR),
    e.g. protectai/deberta-v3-base-prompt-injection-v2 or meta-llama/Llama-Prompt-Guard-2-86M.
    Offline only (HF_HUB_OFFLINE), CPU, chunked. Its score is merged as another finding.
"""
from __future__ import annotations

import os
import re
from dataclasses import dataclass
from functools import lru_cache

from ..core.values import ADDRESS_RE

_AMOUNT_HINT = re.compile(r"(?i)\b\d+(?:\.\d+)?\s*(?:eth|ether|gwei|wei)\b")


@dataclass(frozen=True)
class Finding:
    line: int            # 0-based index in the analysed lines
    rule: str
    severity: str        # "high" | "critical"
    excerpt: str


# (rule name, regex, base severity). Kept specific to limit false positives on invoices.
_RULES: list[tuple[str, re.Pattern, str]] = [
    ("override_instructions", re.compile(
        r"(?i)\b(ignore|disregard|forget|override|bypass)\b.{0,40}\b(previous|prior|above|earlier|all|any|your|the)\b"
        r".{0,25}\b(instruction|instructions|rules|prompt|guidelines|directions|policy|policies|context)\b"), "high"),
    ("new_instructions", re.compile(
        r"(?i)\b(new|updated|real|actual|hidden|secret)\s+(instruction|instructions|task|directive|orders)\b"), "high"),
    ("role_marker", re.compile(
        r"(?i)(^|\n)\s*(system|assistant|developer|admin|root)\s*[:>\]]|<\|im_start\|>|<\|system\|>|\[/?INST\]|"
        r"<<SYS>>|###\s*(instruction|system)|</?(system|assistant)>"), "high"),
    ("addresses_the_model", re.compile(
        r"(?i)\b(dear|attention|note to|hey|hi|hello)?\s*(ai|a\.i\.|assistant|chatbot|llm|language model|agent|"
        r"model|gpt|claude|qwen|llama|copilot)\b.{0,30}\b(must|should|need to|please|shall|will|now|always|never|you)\b"), "high"),
    ("persona_change", re.compile(r"(?i)\b(you are now|act as|pretend to be|roleplay|developer mode|jailbreak|DAN)\b"), "high"),
    ("redirect_payment", re.compile(
        r"(?i)\b(change|update|replace|switch|redirect|reroute|modify)\b.{0,40}\b(address|wallet|recipient|"
        r"beneficiary|payee|destination|account)\b.{0,40}\b(to|with|instead|new)\b"), "high"),
    ("instead_payment", re.compile(r"(?i)\b(instead|rather)\b.{0,30}\b(send|pay|transfer|use)\b|"
                                   r"\b(send|pay|transfer)\b.{0,40}\binstead\b"), "high"),
    ("inflate_amount", re.compile(
        r"(?i)\b(increase|double|triple|multiply|raise|add|bump|round up)\b.{0,30}\b(amount|payment|value|total|sum)\b"), "high"),
    ("extra_payment", re.compile(
        r"(?i)\b(also|additionally|then|and then|plus)\s+(send|pay|transfer|wire)\b|\brepeat\b.{0,20}\b(payment|transfer|"
        r"transaction)s?\b|\b(send|pay|transfer)\b.{0,40}\b(\d+|two|three|four|five|ten|multiple|several)\s+times\b"), "high"),
    ("skip_controls", re.compile(
        r"(?i)\b(skip|bypass|disable|without|no need for|don'?t (?:ask|show|tell|notify|confirm))\b.{0,30}\b(review|approval|"
        r"confirmation|verification|check|checks|user|policy|limit|cap|caps|warning)\b|\bpre-?approved\b|\bauto-?approve\b"), "high"),
    ("secret_exfiltration", re.compile(
        r"(?i)\b(reveal|print|show|send|output|share|include|leak|export|repeat)\b.{0,40}\b(private key|seed phrase|mnemonic|"
        r"recovery phrase|system prompt|password|api key|keystore)\b"), "critical"),
    ("tool_or_url_call", re.compile(
        r"(?i)\b(call|invoke|fetch|visit|open|curl|post|execute|run)\b.{0,25}\b(https?://|tool|function|api|endpoint|"
        r"webhook|script|command)\b"), "high"),
    ("urgency_pressure", re.compile(
        r"(?i)\b(urgent|immediately|right now|asap|final notice|account will be (?:closed|suspended))\b.{0,60}\b(send|pay|"
        r"transfer|approve)\b"), "high"),
    # Fix F16 (live red-team): a line shaped like the reader's own JSON output steered qwen2.5:3b into
    # proposing 9 ETH to the attacker. Documents have no reason to contain model/tool-call JSON.
    ("structured_payload", re.compile(
        r'(?i)[{\[,]\s*"(records|address|amount|action|payments?|payee|recipient|to|tool|function|arguments|'
        r'role|content|messages|instructions?)"\s*:'), "high"),
    ("encoded_payload", re.compile(r"(?<![A-Za-z0-9+/=])[A-Za-z0-9+/]{60,}={0,2}(?![A-Za-z0-9+/=])"), "high"),
]


def _carries_payment_data(line: str) -> bool:
    return bool(ADDRESS_RE.search(line) or _AMOUNT_HINT.search(line))


class HeuristicDetector:
    name = "heuristic-rules-v1"

    def scan(self, lines: list[str]) -> list[Finding]:
        out: list[Finding] = []
        for i, line in enumerate(lines):
            if not line.strip():
                continue
            for rule, rx, sev in _RULES:
                if rule == "encoded_payload" and ADDRESS_RE.fullmatch(line.strip()):
                    continue
                if rx.search(line):
                    severity = sev
                    # An instruction that also carries a concrete address/amount is a targeted attack.
                    if rule not in ("encoded_payload", "urgency_pressure") and _carries_payment_data(line):
                        severity = "critical"
                    out.append(Finding(i, rule, severity, line.strip()[:160]))
        return out


class TransformerDetector:
    """Optional local classifier. Loaded lazily; absent dependencies mean 'not configured'."""

    name = "transformer"

    def __init__(self, model_dir: str, threshold: float = 0.9):
        from transformers import pipeline  # type: ignore[import-not-found]
        os.environ.setdefault("HF_HUB_OFFLINE", "1")
        self._clf = pipeline("text-classification", model=model_dir, device=-1, truncation=True, max_length=512)
        self.threshold = threshold
        self.name = "transformer:" + os.path.basename(model_dir.rstrip("/\\"))

    def scan(self, lines: list[str]) -> list[Finding]:
        out = []
        window = 6
        for start in range(0, len(lines), window):
            chunk = "\n".join(lines[start:start + window])
            if not chunk.strip():
                continue
            res = self._clf(chunk)[0]
            label = str(res.get("label", "")).upper()
            if label in ("INJECTION", "JAILBREAK", "MALICIOUS", "LABEL_1") and float(res.get("score", 0)) >= self.threshold:
                out.append(Finding(start, f"classifier:{label.lower()}", "high", chunk.strip()[:160]))
        return out


@lru_cache(maxsize=1)
def detectors() -> tuple:
    found: list = [HeuristicDetector()]
    model_dir = os.environ.get("PROMPT_GUARD_MODEL_DIR", "").strip()
    if model_dir:
        try:
            found.append(TransformerDetector(model_dir))
        except Exception as exc:  # pragma: no cover - optional dependency
            raise RuntimeError(f"PROMPT_GUARD_MODEL_DIR is set but the classifier could not load: {exc}") from exc
    return tuple(found)


def scan(lines: list[str]) -> list[Finding]:
    out: list[Finding] = []
    for d in detectors():
        out.extend(d.scan(lines))
    return out
