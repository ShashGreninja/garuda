"""Find secrets in user text before it goes anywhere.

Runs locally on the raw text, before masking, memory or any model call. A model
is never asked, because asking would mean showing it the secret. A match means
the whole turn is dropped; the caller only learns the *kind* of secret.

Detectors:
- private keys: 64 hex characters (with or without 0x), extended keys
  (xprv/tprv), keystore JSON, PEM private-key blocks;
- seed phrases: runs of BIP-39 English words (`mnemonic` wordlist);
- API keys and tokens: `detect-secrets` provider plugins (AWS, GitHub, Slack,
  JWT, Stripe, ...) plus a few prefixes it doesn't know (OpenRouter, OpenAI,
  Anthropic, Google).

Limits (see docs/pipeline/INADEQUACIES.md): a secret split across lines with
other text between, a seed phrase with many typos, or an unknown token format
can pass.
"""
from __future__ import annotations

import re
import unicodedata
from dataclasses import dataclass
from functools import lru_cache

_HEX64 = re.compile(r"(?<![0-9A-Za-z])(?:0[xX])?[0-9a-fA-F]{64}(?![0-9A-Za-z])")
# Hex groups of 4+ separated only by whitespace (space, newline, NBSP): a key split up (BUG-021).
_HEX_GROUPS = re.compile(r"(?<![0-9A-Za-z])(?:0[xX])?[0-9a-fA-F]{4,}(?:\s+[0-9a-fA-F]{4,})+(?![0-9A-Za-z])")
_XPRV = re.compile(r"\b[xtyzuv]prv[1-9A-HJ-NP-Za-km-z]{100,112}\b")
_PEM = re.compile(r"-----BEGIN (?:[A-Z ]+ )?PRIVATE KEY-----", re.IGNORECASE)
_KEYSTORE = re.compile(r'"ciphertext"\s*:', re.IGNORECASE)
_EXTRA_TOKENS = re.compile(
    r"(?<![A-Za-z0-9])(?:"
    r"sk-or-v1-[0-9a-f]{32,}"           # OpenRouter
    r"|sk-ant-[A-Za-z0-9_-]{20,}"       # Anthropic
    r"|sk-(?:proj-)?[A-Za-z0-9_-]{20,}"  # OpenAI style
    r"|AIza[0-9A-Za-z_-]{35}"           # Google API key
    r"|hf_[A-Za-z0-9]{30,}"             # Hugging Face
    r")"
)
_PASSWORD_PHRASE = re.compile(
    r"\b(?:password|passphrase|passwd|pwd|pw)\s*(?:is\b|=|:)\s*\S+"
    r"|\bpass\s*[=:]\s*\S+"
    # "password hunter22!": no separator, so the next word must look like one (a digit in it, 6+ chars)
    r"|\b(?:password|passphrase|passwd|pwd|pw)\s+(?=\S*\d)\S{6,}",
    re.IGNORECASE,
)

SEED_WINDOW = 12
SEED_MIN_WORDS = 11  # of 12 consecutive tokens; tolerates one typo
SEED_WIDE_WINDOW = 16
SEED_WIDE_MIN = 12   # all 12 words with up to 4 other words between them
# Wallets show "1. word", "1) word", "1.word", table cells, commas, hyphens: split on all of them
# and drop the numbering before counting words (BUG-021).
_SEED_SPLIT = re.compile(r"[\s,;|/\\.()\[\]:!?\"'<>{}*#=+_-]+")


@dataclass(frozen=True)
class Finding:
    kind: str  # "a private key", "a recovery (seed) phrase", "an API key or token", "a password"


@lru_cache(maxsize=1)
def _bip39_words() -> frozenset[str]:
    from mnemonic import Mnemonic

    return frozenset(Mnemonic("english").wordlist)


@lru_cache(maxsize=1)
def _detect_secrets_plugins() -> list[dict]:
    from detect_secrets.core.plugins.util import get_mapping_from_secret_type_to_class

    skip = {"KeywordDetector", "IPPublicDetector"}
    return [
        {"name": cls.__name__}
        for cls in get_mapping_from_secret_type_to_class().values()
        if "Entropy" not in cls.__name__ and cls.__name__ not in skip
    ]


def _window_hit(hits: list[int], window: int, need: int) -> bool:
    if len(hits) < need:
        return False
    run = sum(hits[:window])
    if run >= need:
        return True
    for i in range(window, len(hits)):
        run += hits[i] - hits[i - window]
        if run >= need:
            return True
    return False


@lru_cache(maxsize=1)
def _bip39_prefixes() -> frozenset[str]:
    # Every BIP-39 English word is unique in its first 4 letters, and wallets accept the prefix.
    return frozenset(w[:4] for w in _bip39_words())


def _seed_phrase(text: str) -> bool:
    words, prefixes = _bip39_words(), _bip39_prefixes()
    tokens = [t.lower() for t in _SEED_SPLIT.split(text) if t and not t.isdigit()]
    hits = [1 if (t.isalpha() and t in words) else 0 for t in tokens]
    if _window_hit(hits, SEED_WINDOW, SEED_MIN_WORDS) or _window_hit(hits, SEED_WIDE_WINDOW, SEED_WIDE_MIN):
        return True
    # Up to two typos: 12 tokens in a row that are all BIP-39 words or share a word's 4-letter prefix,
    # with at least 10 exact (BUG-021).
    near = [1 if (t.isalpha() and len(t) >= 3 and (t in words or t[:4] in prefixes)) else 0 for t in tokens]
    for i in range(0, max(0, len(tokens) - SEED_WINDOW) + 1):
        if sum(near[i:i + SEED_WINDOW]) == SEED_WINDOW and sum(hits[i:i + SEED_WINDOW]) >= SEED_WINDOW - 2:
            return True
    return False


def _split_hex_key(text: str) -> bool:
    for m in _HEX_GROUPS.finditer(text):
        hexes = re.sub(r"\s+", "", m.group(0))
        if hexes[:2] in ("0x", "0X"):
            hexes = hexes[2:]
        if len(hexes) == 64:
            return True
    return False


def _provider_token(text: str) -> bool:
    if _EXTRA_TOKENS.search(text):
        return True
    from detect_secrets.core.scan import scan_line
    from detect_secrets.settings import transient_settings

    with transient_settings({"plugins_used": _detect_secrets_plugins()}):
        for line in text.splitlines() or [text]:
            for _ in scan_line(line):
                return True
    return False


def scan(text: str) -> Finding | None:
    """Return the first kind of secret found, or None. Never returns the secret."""
    if not text:
        return None
    text = unicodedata.normalize("NFKC", text)   # fullwidth or math-styled keys and words fold to ASCII
    if _HEX64.search(text):
        # Fail closed: a transaction hash has the same shape. Say so, so the user knows why (BUG-040).
        return Finding("a private key (64 hex characters; if it is a transaction hash, leave it out)")
    if _split_hex_key(text) or _XPRV.search(text) or _PEM.search(text) or _KEYSTORE.search(text):
        return Finding("a private key")
    if _seed_phrase(text):
        return Finding("a recovery (seed) phrase")
    if _provider_token(text):
        return Finding("an API key or token")
    if _PASSWORD_PHRASE.search(text):
        return Finding("a password")
    return None


def redact(text: str) -> str:
    """Replace secret-shaped spans for logs. Coarser than scan(): it errs towards hiding."""
    text = _HEX64.sub("<redacted-hex64>", text)
    text = _XPRV.sub("<redacted-xprv>", text)
    text = _EXTRA_TOKENS.sub("<redacted-token>", text)
    text = _PASSWORD_PHRASE.sub("<redacted-password>", text)
    if _seed_phrase(text):
        return "<redacted: possible seed phrase>"
    return text
