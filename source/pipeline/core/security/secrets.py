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

Limits (see reference/pipeline/INADEQUACIES.md): a secret split across lines with
other text between, a seed phrase with many typos, or an unknown token format
can pass.
"""
from __future__ import annotations

import re
from dataclasses import dataclass
from functools import lru_cache

_HEX64 = re.compile(r"(?<![0-9A-Za-z])(?:0[xX])?[0-9a-fA-F]{64}(?![0-9A-Za-z])")
_XPRV = re.compile(r"\b[xtyzuv]prv[1-9A-HJ-NP-Za-km-z]{100,112}\b")
_PEM = re.compile(r"-----BEGIN (?:[A-Z ]+ )?PRIVATE KEY-----")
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
    r"\b(?:password|passphrase|passwd|keystore password)\s*(?:is|=|:)\s*\S+", re.IGNORECASE
)

_URL = re.compile(r"https?://", re.IGNORECASE)
RPC_HINT = (" To add an RPC provider whose address holds a key, type /rpc add <network> <name> <url>: "
            "the wallet handles it itself and no model sees it.")

SEED_WINDOW = 12
SEED_MIN_WORDS = 11  # of 12 consecutive tokens; tolerates one typo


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


def _seed_phrase(text: str) -> bool:
    words = _bip39_words()
    tokens = [t.strip(".,;:!?\"'()[]").lower() for t in text.split()]
    hits = [1 if (t.isalpha() and t in words) else 0 for t in tokens]
    if len(hits) < SEED_WINDOW:
        return False
    run = sum(hits[:SEED_WINDOW])
    if run >= SEED_MIN_WORDS:
        return True
    for i in range(SEED_WINDOW, len(hits)):
        run += hits[i] - hits[i - SEED_WINDOW]
        if run >= SEED_MIN_WORDS:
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
    if _HEX64.search(text) or _XPRV.search(text) or _PEM.search(text) or _KEYSTORE.search(text):
        return Finding("a private key")
    if _seed_phrase(text):
        return Finding("a recovery (seed) phrase")
    if _provider_token(text):
        return Finding("an API key or token")
    if _PASSWORD_PHRASE.search(text):
        return Finding("a password")
    return None


def hint(text: str) -> str:
    """What to add to the refusal: a dropped turn with a web address was probably an RPC URL with a key."""
    return RPC_HINT if _URL.search(text) else ""


_LOG_URL = re.compile(r"\b((?:https?|wss?)://)(?:[^\s/@'\"<>]*@)?([^\s/?#'\"<>]+)([/?#][^\s'\"<>]*)?", re.IGNORECASE)


def scrub_urls(text: str) -> str:
    """URLs keep only their scheme and host for logs (D124): an RPC key often sits in the path
    (Alchemy, Infura), the query or the userinfo, where no token pattern can recognise it."""
    def one(m: re.Match) -> str:
        rest = m.group(3) or ""
        return f"{m.group(1)}{m.group(2)}{'/…' if len(rest) > 1 else rest}"
    return _LOG_URL.sub(one, text)


def redact_for_log(text: str) -> str:
    """`redact` plus `scrub_urls`: what any line written to a log goes through (D124)."""
    return scrub_urls(redact(text))


def redact(text: str) -> str:
    """Replace secret-shaped spans for logs. Coarser than scan(): it errs towards hiding."""
    text = _HEX64.sub("<redacted-hex64>", text)
    text = _XPRV.sub("<redacted-xprv>", text)
    text = _EXTRA_TOKENS.sub("<redacted-token>", text)
    text = _PASSWORD_PHRASE.sub("<redacted-password>", text)
    if _seed_phrase(text):
        return "<redacted: possible seed phrase>"
    return text
