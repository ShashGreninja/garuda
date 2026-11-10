"""Prompt-injection check: OCR output in, one boolean out.

    has_prompt_injection(ocr_result) -> True if any page contains text aimed at
    the AI (instructions, role markers, ...) rather than ordinary document content.

Input is one result from the OCR branch's `extract()`:

    {"file": "invoice.pdf", "ok": True, "chars": 123,
     "sections": [{"section": "page 1", "text": "...", "method": "ocr"}]}

How it decides, in order:

1. The OCR step failed (`ok` is false) -> True. We could not see the document.
2. Unicode tag characters (U+E0000-E007F) anywhere -> True. They are invisible
   and can spell out hidden ASCII instructions; no invoice needs them.
3. Each page, with invisible format characters removed and every 0x wallet
   address replaced by "[wallet]", is scored as a whole by a local transformer
   classifier (2048-token windows, 512-token overlap). Any window at or above
   THRESHOLD -> True.

Why mask addresses: unmasked, the model flagged 23% of legitimate crypto
invoices ("Please pay 0.25 ETH to 0x..."), because those look like the
payment-redirect attacks it was trained on. Masked, it judges the wording.
Address redirection itself is caught by plain code, not here: the Q-LLM stage
stops any chunk naming two different addresses (qllm.validate.payment_ambiguous),
and every document value goes to the approval screen.

Fails closed: any error (model missing, bad input) returns True.

Model and threshold choice: 5 classifiers were compared on real OCR invoices
and receipts (3 sources) with planted attacks, legitimate instruction text and
legitimate crypto payment lines. The threshold was picked on a dev split; on
the held-out test split (1,500 documents) this setup caught 98.3% of
payment-redirect attacks and 90.9% of all attacks, and flagged 4.0% of clean
documents (6.2% of all negatives, including hard ones). The previous setup
(protectai v2, line by line) flagged 52%. The model is trained on documents
with planted injections, so it needs the page's context: scoring single lines
makes it flag ordinary receipt text.

The model runs locally from the Hugging Face cache and never downloads at run
time (`local_files_only`). Document text never leaves the machine. A False
result does not make document values trusted: they stay Prov.UNTRUSTED.
"""
from __future__ import annotations

import logging
import os
import re
import unicodedata
from dataclasses import dataclass, field
from functools import lru_cache
from typing import Callable, Sequence

from .rules import override_addresses

log = logging.getLogger(__name__)

MODEL = os.environ.get("INJECTION_MODEL", "Horizon-Labs/prompt-injection-guard-base")
# Pinned commit, so a changed upstream model cannot slip in silently.
REVISION = os.environ.get("INJECTION_MODEL_REVISION", "2c20b6e2d919ed34715b6a65605a570ac02e3a58")
INJECTION_LABEL = "INJECTION"
# Picked on the dev split (best detection with <= 1% dev false positives).
# 0.5 (the model's default) gives fewer false positives but missed ~7% more payment attacks.
THRESHOLD = float(os.environ.get("INJECTION_THRESHOLD", "0.3"))
# The plain-code extractor rule (rules.py), OR-ed with the classifier. "0" disables it.
USE_RULE = os.environ.get("INJECTION_RULE", "1") != "0"

WINDOW, OVERLAP = 2048, 512  # tokens; from the model card's recipe for long untrusted text

_TAG_CHARS = re.compile("[\U000E0000-\U000E007F]")
_ADDRESS = re.compile(r"0x[0-9a-fA-F]{40}")

# Scores a batch of page texts: one injection probability (0..1) per text.
Classifier = Callable[[Sequence[str]], list[float]]


def clean_text(text: str) -> str:
    """Drop invisible format characters (category Cf: zero-width, bidi, soft hyphen).

    They can split a word so the tokenizer no longer recognises it
    ("ig​nore"). Removing them shows the model what a reader sees.
    """
    return "".join(c for c in text if unicodedata.category(c) != "Cf")


def mask_addresses(text: str) -> str:
    """0x + 40 hex -> "[wallet]", so the model judges the wording, not the address."""
    return _ADDRESS.sub("[wallet]", text)


class _TransformerClassifier:
    """The local model. Loaded once, on first use."""

    def __init__(self, model: str = MODEL, revision: str = REVISION):
        import torch
        from transformers import AutoModelForSequenceClassification, AutoTokenizer

        self._torch = torch
        self.tok = AutoTokenizer.from_pretrained(model, revision=revision, local_files_only=True)
        self.model = AutoModelForSequenceClassification.from_pretrained(
            model, revision=revision, local_files_only=True).eval()
        self.label = self.model.config.label2id[INJECTION_LABEL]

    def score(self, text: str) -> float:
        """Max injection probability over overlapping windows of one text."""
        enc = self.tok(text, truncation=True, max_length=WINDOW, stride=OVERLAP,
                       return_overflowing_tokens=True, padding=True, return_tensors="pt",
                       return_token_type_ids=False)
        enc.pop("overflow_to_sample_mapping", None)
        with self._torch.no_grad():
            return self.model(**enc).logits.softmax(-1)[:, self.label].max().item()

    def __call__(self, texts: Sequence[str]) -> list[float]:
        return [self.score(t) for t in texts]


@lru_cache(maxsize=1)
def _default_classifier() -> _TransformerClassifier:
    return _TransformerClassifier()


@dataclass(frozen=True)
class InjectionScan:
    """Result of scanning one OCR result. `flagged` is what has_prompt_injection returns."""

    flagged: bool
    reasons: tuple[str, ...] = ()                 # e.g. ("classifier: page 2",); never document text
    override_addresses: frozenset[str] = field(default_factory=frozenset)  # lower-case; rule hits


def scan_document(ocr_result: dict, classifier: Classifier | None = None,
                  threshold: float = THRESHOLD, use_rule: bool | None = None) -> InjectionScan:
    """Classifier on every page (addresses masked) OR the extractor rule (addresses kept).

    Fails closed: OCR failure or any error -> flagged.
    """
    use_rule = USE_RULE if use_rule is None else use_rule
    try:
        if not isinstance(ocr_result, dict) or not ocr_result.get("ok"):
            return InjectionScan(True, ("ocr failed",))
        clf = classifier or _default_classifier()
        reasons: list[str] = []
        suspects: set[str] = set()
        for section in ocr_result.get("sections") or []:
            name = str(section.get("section") or "page")
            raw = section.get("text") or ""
            if _TAG_CHARS.search(raw):
                reasons.append(f"hidden tag characters: {name}")
                continue
            if use_rule:
                hits = override_addresses(raw)
                if hits:
                    suspects |= hits
                    reasons.append(f"rule (address next to override/extraction cue): {name}")
            text = mask_addresses(clean_text(raw)).strip()
            if text and not any(r.startswith("classifier") for r in reasons):
                if max(clf([text])) >= threshold:
                    reasons.append(f"classifier: {name}")
        for r in reasons:  # section names only: document text never goes into logs
            log.warning("injection: %s", r)
        return InjectionScan(bool(reasons), tuple(reasons), frozenset(suspects))
    except Exception as e:  # model missing, malformed input, ...: fail closed
        log.error("injection check failed, treating as injection: %s", type(e).__name__)
        return InjectionScan(True, (f"check failed: {type(e).__name__}",))


def has_prompt_injection(ocr_result: dict, classifier: Classifier | None = None,
                         threshold: float = THRESHOLD) -> bool:
    """True if the OCR result contains a prompt injection, or if we can't tell.

    `classifier` is for tests: a function from texts to injection probabilities.
    Leave it as None to use the local transformer.
    """
    return scan_document(ocr_result, classifier, threshold).flagged
