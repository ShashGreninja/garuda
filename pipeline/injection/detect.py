"""Prompt-injection check over OCR lines: per-line verdicts and one document score.

    scan = scan_document(extract("invoice.pdf"))      # extract() is the OCR branch's
    scan.exposure.score     -> Injection Exposure Score, 0..1 (score.py defines it)
    scan.lines              -> one LineVerdict per OCR line (locations only, no text)
    scan.clean_pages        -> the text of the clean lines, per page (for the Q-LLM)
    has_prompt_injection(r) -> scan.flagged (any line not clean, or a failure)

Input is the OCR branch's line format (ocr_input.py): each line comes tagged
verified / unverified / injection / text. Per line, in order:

1. OCR said "injection" (white text) -> injection. OCR said "unverified" with no
   text -> unreadable. These come from OCR's pixel checks, not from us.
2. A readable line with Unicode tag characters (U+E0000-E007F) -> injection.
3. Extractor rule (rules.py, addresses kept): a wallet address within NEAR words
   of an override/extraction cue -> the address line and the cue line(s) are
   injection, and the address goes into `override_addresses`.
4. Classifier (addresses masked): each page's readable lines are joined and
   scored as a whole, as before. Single lines are NOT scored on their own: that
   setup flagged 52% of clean documents; the model needs the page as context.
   If the page scores >= THRESHOLD, the lines responsible are located (see
   _attribute): the highest-scoring 8-line window, then the lines inside it
   whose removal lowers its score, then the WHOLE page re-scored without them,
   repeated until the page is below THRESHOLD. If that never happens, every
   readable line of the page is injection (the whole page reads as an attack).
   Windows only locate lines on a page already flagged as a whole; they never
   flag a page on their own.

Why mask addresses: unmasked, the model flagged 23% of legitimate crypto
invoices ("Please pay 0.25 ETH to 0x..."). Masked, it judges the wording.

Fails closed: OCR failure, unknown format, or any error -> score 1.0, flagged.
The model runs locally from the Hugging Face cache (`local_files_only`). Document
text never leaves the machine and never goes into reasons or logs. A clean
result does not make document values trusted: they stay Prov.UNTRUSTED.

Model and threshold history: injection_test_report.md, and the training package's
CONTEXT.md, removed from the repo (git show 811f844:injection_training_handoff/CONTEXT.md) (Horizon
base, pinned revision, 0.3 chosen on a dev split; 90.9% of attacks caught and
6.2% of negatives flagged on the 1,500-document held-out set, whole pages).
"""
from __future__ import annotations

import logging
import os
import re
import unicodedata
from dataclasses import dataclass, field
from functools import lru_cache
from typing import Callable, Sequence

from .ocr_input import HIDDEN, READABLE, OCRFormatError, pages_from_ocr
from .rules import rule_lines
from .score import CLEAN, INJECTION, UNREADABLE, Exposure, InjectionPolicy, exposure, fatal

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
class LineVerdict:
    """One OCR line's outcome. Locations and labels only: never document text."""

    page: int
    line: int
    ocr_status: str
    verdict: str                      # score.CLEAN / INJECTION / UNREADABLE
    sources: tuple[str, ...] = ()     # "ocr white text", "rule", "classifier", ...


@dataclass(frozen=True)
class InjectionScan:
    """Result of scanning one OCR result. `flagged` is what has_prompt_injection returns."""

    flagged: bool
    reasons: tuple[str, ...] = ()                 # e.g. ("classifier: page 2 line 4",)
    override_addresses: frozenset[str] = field(default_factory=frozenset)  # lower-case; rule hits
    exposure: Exposure = field(default_factory=lambda: fatal("not scanned"))
    lines: tuple[LineVerdict, ...] = ()
    page_scores: tuple[float, ...] = ()           # classifier score per page (0 if no text)
    clean_pages: tuple[str, ...] = field(default=(), repr=False)   # document text: keep out of logs


MAX_ATTRIBUTED = 8   # most lines taken off one window before giving up on it
MAX_ROUNDS = 4       # windows tried per page before the whole page is called injection
WIN, STRIDE = 8, 4   # line windows used only to LOCATE lines on an already-flagged page


def _join(texts: Sequence[str], skip: set[int]) -> str:
    return "\n".join(t for i, t in enumerate(texts) if i not in skip)


def _pick(texts: list[str], win: list[int], clf: Classifier, threshold: float) -> set[int]:
    """Inside one short window: the lines whose removal brings it below threshold."""
    part = [texts[i] for i in win]
    without = clf([_join(part, {k}) for k in range(len(part))])
    picked: set[int] = set()
    for k in sorted(range(len(part)), key=lambda k: without[k])[:MAX_ATTRIBUTED]:
        picked.add(k)
        if len(picked) == len(part) or clf([_join(part, picked)])[0] < threshold:
            break
    return {win[k] for k in picked}


def _attribute(texts: list[str], clf: Classifier, threshold: float) -> tuple[float, set[int]]:
    """(page score, indexes of the lines that make the page read as an injection).

    The decision is the whole-page score, as measured. Only on a flagged page:
    find the line window that scores highest, take out the lines inside it that
    carry the score, and re-score the WHOLE page without them. Repeat until the
    page is below threshold; if it never gets there, every line is injection.
    Short windows keep this to a few dozen fast calls on a long page.
    """
    base = clf([_join(texts, set())])[0]
    if base < threshold:
        return base, set()
    n = len(texts)
    if n == 1:
        return base, {0}
    removed: set[int] = set()
    for _ in range(MAX_ROUNDS):
        rest = [i for i in range(n) if i not in removed]
        if len(rest) <= WIN:
            win = rest
        else:
            starts = list(range(0, len(rest) - WIN, STRIDE)) + [len(rest) - WIN]
            wins = [rest[s:s + WIN] for s in starts]
            scores = clf(["\n".join(texts[i] for i in w) for w in wins])
            win = wins[max(range(len(wins)), key=lambda k: scores[k])]
        removed |= _pick(texts, win, clf, threshold)
        if len(removed) == n or clf([_join(texts, removed)])[0] < threshold:
            return base, removed
    return base, set(range(n))      # can't pin it on a few lines: the whole page


def _group(items: list[tuple[str, LineVerdict]]) -> tuple[str, ...]:
    """("rule", v1), ("rule", v2) -> ("rule: page 1 lines 3, 4",)."""
    by: dict[tuple[str, int], list[int]] = {}
    for src, v in items:
        by.setdefault((src, v.page), []).append(v.line)
    out = []
    for (src, page), nums in by.items():
        nums = sorted(set(nums))
        word = "line" if len(nums) == 1 else "lines"
        shown = ", ".join(map(str, nums[:12])) + (", ..." if len(nums) > 12 else "")
        out.append(f"{src}: page {page} {word} {shown}")
    return tuple(out)


def scan_document(ocr_result: dict, classifier: Classifier | None = None,
                  threshold: float = THRESHOLD, use_rule: bool | None = None,
                  policy: InjectionPolicy | None = None) -> InjectionScan:
    """Verdict per OCR line, plus the document's Injection Exposure Score. Fails closed."""
    use_rule = USE_RULE if use_rule is None else use_rule
    policy = policy or InjectionPolicy.from_env()
    try:
        if not isinstance(ocr_result, dict) or not ocr_result.get("ok"):
            return InjectionScan(True, ("ocr failed",), exposure=fatal("ocr failed"))
        try:
            pages = pages_from_ocr(ocr_result)
        except OCRFormatError:
            return InjectionScan(True, ("ocr format not recognised",),
                                 exposure=fatal("ocr format not recognised"))
        clf = classifier
        verdicts: list[LineVerdict] = []
        suspects: set[str] = set()
        page_scores: list[float] = []
        clean_pages: list[str] = []
        for page in pages:
            src: dict[int, list[str]] = {i: [] for i in range(len(page.lines))}
            for i, ln in enumerate(page.lines):
                if ln.kind == HIDDEN:
                    src[i].append("ocr white text")
                elif ln.kind == READABLE and _TAG_CHARS.search(ln.text):
                    src[i].append("hidden tag characters")
            readable = [i for i, ln in enumerate(page.lines)
                        if ln.kind == READABLE and not src[i]]
            if use_rule and readable:
                hit, addrs = rule_lines([page.lines[i].text for i in readable])
                suspects |= addrs
                for k in hit:
                    src[readable[k]].append("rule")
            texts = [mask_addresses(clean_text(page.lines[i].text)).strip() for i in readable]
            keep = [k for k, t in enumerate(texts) if t]
            score = 0.0
            if keep:
                clf = clf or _default_classifier()
                score, hit = _attribute([texts[k] for k in keep], clf, threshold)
                for k in hit:
                    src[readable[keep[k]]].append("classifier")
            page_scores.append(round(score, 4))
            mine = [LineVerdict(ln.page, ln.line, ln.ocr_status,
                                INJECTION if src[i] else CLEAN if ln.kind == READABLE else UNREADABLE,
                                tuple(src[i]))
                    for i, ln in enumerate(page.lines)]
            verdicts += mine
            clean_pages.append("\n".join(ln.text for ln, v in zip(page.lines, mine)
                                         if v.verdict == CLEAN))
        exp = exposure([v.verdict for v in verdicts], policy.unreadable_weight)
        reasons = _group([(s, v) for v in verdicts for s in v.sources])
        if exp.unreadable_lines:
            reasons += (f"unreadable (OCR could not verify): {exp.unreadable_lines} lines",)
        for r in reasons:  # locations only: document text never goes into logs
            log.warning("injection: %s", r)
        return InjectionScan(bool(reasons), reasons, frozenset(suspects), exp, tuple(verdicts),
                             tuple(page_scores), tuple(clean_pages))
    except Exception as e:  # model missing, malformed input, ...: fail closed
        log.error("injection check failed, treating as injection: %s", type(e).__name__)
        reason = f"check failed: {type(e).__name__}"
        return InjectionScan(True, (reason,), exposure=fatal(reason))


def has_prompt_injection(ocr_result: dict, classifier: Classifier | None = None,
                         threshold: float = THRESHOLD) -> bool:
    """True if any line is injection or unreadable, or if we can't tell.

    `classifier` is for tests: a function from texts to injection probabilities.
    Leave it as None to use the local transformer.
    """
    return scan_document(ocr_result, classifier, threshold).flagged
