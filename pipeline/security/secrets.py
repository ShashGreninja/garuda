"""Secret detection and log redaction.

Two separate jobs (see llm_context review, point 3):

* detect(): used on the user's prompt and on documents BEFORE any model sees them.
  A likely private key or seed phrase stops that workflow. The input is never
  silently rewritten, because rewritten evidence no longer matches what the user saw.
* redact(): used only on output channels (audit log, error messages). It may replace text.

Patterns adapted from branch cli_input (cli.py secret scrubber).
"""
from __future__ import annotations

import re
from dataclasses import dataclass
from functools import lru_cache

_HEX64 = re.compile(r"(?<![0-9A-Fa-f])(?:0x)?[0-9A-Fa-f]{64}(?![0-9A-Fa-f])")
_XPRV = re.compile(r"\b[xtyz]prv[1-9A-HJ-NP-Za-km-z]{100,}\b")
_WIF = re.compile(r"\b[5KL][1-9A-HJ-NP-Za-km-z]{50,51}\b")
_LABELLED = re.compile(r"(?i)\b(private[\s_-]?key|secret[\s_-]?key|seed[\s_-]?phrase|mnemonic|"
                       r"recovery[\s_-]?phrase|keystore[\s_-]?password|api[\s_-]?key|password|passwd)\b\s*[:=]\s*\S+")
_API_KEYS = [
    re.compile(r"\bsk-[A-Za-z0-9_\-]{20,}"),
    re.compile(r"\bAIza[0-9A-Za-z_\-]{35}\b"),
    re.compile(r"\bghp_[A-Za-z0-9]{36}\b"),
    re.compile(r"\bAKIA[0-9A-Z]{16}\b"),
    re.compile(r"\beyJ[\w\-]{10,}\.[\w\-]{10,}\.[\w\-]{10,}"),
]
_WORD = re.compile(r"[a-z]+")


@lru_cache(maxsize=1)
def _bip39() -> frozenset[str]:
    try:
        from mnemonic import Mnemonic
        return frozenset(Mnemonic("english").wordlist)
    except Exception:  # pragma: no cover - dependency missing: fall back to labels only
        return frozenset()


@dataclass(frozen=True)
class SecretHit:
    kind: str
    start: int
    end: int


def _mnemonic_runs(text: str) -> list[SecretHit]:
    """12+ consecutive BIP-39 words (separated only by whitespace/punctuation/numbering)."""
    words = _bip39()
    if not words:
        return []
    hits, run = [], []
    lowered = text.lower()
    last_end = 0
    for m in _WORD.finditer(lowered):
        gap = lowered[last_end:m.start()]
        contiguous = re.fullmatch(r"[\s,;.:\-\d)]*", gap) is not None
        if m.group() in words and (contiguous or not run):
            run.append(m)
        else:
            if len(run) >= 12:
                hits.append(SecretHit("seed phrase", run[0].start(), run[-1].end()))
            run = [m] if m.group() in words else []
        last_end = m.end()
    if len(run) >= 12:
        hits.append(SecretHit("seed phrase", run[0].start(), run[-1].end()))
    return hits


def detect(text: str) -> list[SecretHit]:
    hits: list[SecretHit] = []
    for m in _HEX64.finditer(text):
        hits.append(SecretHit("64-hex value (private key or tx hash)", m.start(), m.end()))
    for rx, kind in ((_XPRV, "extended private key"), (_WIF, "WIF private key"), (_LABELLED, "labelled secret")):
        for m in rx.finditer(text):
            hits.append(SecretHit(kind, m.start(), m.end()))
    for rx in _API_KEYS:
        for m in rx.finditer(text):
            hits.append(SecretHit("API key or token", m.start(), m.end()))
    hits.extend(_mnemonic_runs(text))
    return sorted(hits, key=lambda h: h.start)


def redact(text: str) -> str:
    """For logs and error messages only. Replaces every detected secret with a placeholder."""
    if not isinstance(text, str) or not text:
        return text
    out, last = [], 0
    for h in detect(text):
        if h.start < last:
            continue
        out.append(text[last:h.start])
        out.append(f"[REDACTED {h.kind}]")
        last = h.end
    out.append(text[last:])
    return "".join(out)
