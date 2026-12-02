"""Mask private data in Claude Code's requests to Anthropic and restore it in the replies.

No LiteLLM imports here: `eth_guard.py` wires this into the LiteLLM proxy, and the tests
drive it directly.

What happens to a request (an Anthropic `/v1/messages` body):

  REDACTED for good (never sent, never restored):
    - API tokens: ghp_/github_pat_, sk-..., xox?-..., AKIA..., anything after "Bearer";
    - a private key next to a label ("private key", "secret key", "signing key", "pk",
      or an env-style NAME_KEY=), 64 hex characters with or without 0x;
    - a seed phrase: 12 or more BIP-39 words in a row.
    The model sees [REDACTED_PRIVATE_KEY] / [REDACTED_SEED_PHRASE] and cannot get the
    value back. Redacting (not refusing the request) keeps a Claude Code session usable
    after a file read pulled a secret into its history.

  MASKED (swapped for a token, swapped back in the reply), found with Presidio recognizers:
    ETH_ADDRESS    0x + 40 hex                     -> <ETH_ADDRESS_1>
    ETH_HASH       0x + 64 hex (tx hash, key)      -> <ETH_HASH_2>
    ENS_NAME       name.eth                        -> <ENS_NAME_3>
    EMAIL_ADDRESS  Presidio's email recognizer     -> <EMAIL_ADDRESS_4>
    PHONE_NUMBER   Presidio's phone recognizer, only numbers written with + or separators
    PRIVATE_WORD   each line of ~/.mask-proxy/words.txt (names, payees, ...), any case
    PERSON         spaCy NER, only with MASK_NER=1 and only on text you typed (it tags
                   words like "Pipeline" or "Git" as people in code and tool output)
    AMOUNT         the number of an amount with a unit ("5 eth" -> "<AMOUNT_5> eth"), only in
                   text you typed: never in the system prompt, <system-reminder> context
                   (CLAUDE.md and the like), file reads or tool/MCP results, which are full of
                   numbers that are not yours. Units: MASK_AMOUNT_UNITS (default eth,ether,gwei,wei)

Tokens look nothing like an address on purpose: if one is ever not restored, it fails
loudly instead of becoming a payment to a fake address. The same value always gets the
same token (the table is saved), so the conversation stays consistent over turns and
Anthropic's prompt cache still hits.

What is walked: `system`, and in `messages` every text block, tool_use input and
tool_result. Thinking blocks are never touched (they carry a signature), nor are tool
definitions or images.

What is restored in a reply: text blocks and tool_use inputs, streamed or not. Thinking
is left masked (changing it would break its signature on the next turn).
"""

from __future__ import annotations

import copy
import hashlib
import json
import logging
import os
import re
import tempfile
from collections import OrderedDict
from collections.abc import Iterable
from pathlib import Path

from presidio_analyzer import Pattern, PatternRecognizer, RecognizerResult
from presidio_analyzer.predefined_recognizers import EmailRecognizer, PhoneRecognizer

log = logging.getLogger("claude_mask")

HERE = Path(__file__).resolve().parent
STATE_DIR = Path(os.environ.get("MASK_STATE_DIR", Path.home() / ".mask-proxy"))
TABLE_PATH = Path(os.environ.get("MASK_TABLE", STATE_DIR / "claude-table.json"))
WORDS_PATH = Path(os.environ.get("MASK_WORDS", STATE_DIR / "words.txt"))
WORDLIST_PATH = HERE.parent / "bip39-english.txt"
WORDLIST_SHA256 = "2f5eed53a4727b4bf8880d8f3f199efc90e58503646d9ff8eff3a2ed3b24dbda"  # official BIP-39 list

PLACEHOLDER_NOTE = (
    "Some values in this conversation were replaced by a local privacy filter with placeholders "
    "such as <ETH_ADDRESS_1>, <EMAIL_ADDRESS_2>, <PRIVATE_WORD_3> or <AMOUNT_4> (a number, its unit "
    "written after it). Treat each one as the value it "
    "stands for and copy it exactly, angle brackets included, wherever the value is needed (in "
    "replies, commands, files and tool calls): it is swapped back to the real value on this "
    "machine. Never guess, invent or change a placeholder. [REDACTED_...] markers are secrets that "
    "were removed for good: ask the user, never try to recover them."
)

# ---- secrets: redact for good ---------------------------------------------------

LABELED_KEY = re.compile(
    r"(?:(?i:priv(?:ate)?[\s_-]*key|secret[\s_-]*key|signing[\s_-]*key|(?<![a-z])pk)"
    r"|[A-Z0-9_]*KEY\s*[=:])"
    r"[^\n]{0,30}?(?<![0-9A-Za-z])((?:0x)?[0-9a-fA-F]{64})(?![0-9A-Za-z])"
)
WORD = re.compile(r"[a-z]+")
# "abandon ability", "1. abandon 2. ability", ["abandon","ability"]. No ":" so a JSON key
# never joins a phrase, and no "-" so command lines like "cargo run -- tag add" don't either.
WORD_GAP = re.compile(r"[\s,.;()\[\]\"'\\\d]{1,8}")
SEED_MIN_WORDS = 12
# API tokens (docs/HARNESS-SECURITY-POLICY.md section 6): GitHub, OpenAI/Anthropic-style sk-,
# Slack, AWS access key ids, and any Bearer token.
API_TOKEN = re.compile(
    r"(?<![A-Za-z0-9_-])(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{20,}"
    r"|xox[abposr]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16})(?![A-Za-z0-9_-])"
    r"|(?i:bearer)\s+([A-Za-z0-9._~+/=-]{20,})"
)
REDACTED_TOKEN = "[REDACTED_API_TOKEN]"
REDACTED_KEY = "[REDACTED_PRIVATE_KEY]"
REDACTED_SEED = "[REDACTED_SEED_PHRASE]"


def _load_wordlist() -> frozenset[str]:
    raw = WORDLIST_PATH.read_bytes()
    if hashlib.sha256(raw).hexdigest() != WORDLIST_SHA256:
        raise RuntimeError(f"{WORDLIST_PATH} is not the official BIP-39 English list")
    return frozenset(raw.decode().split())


BIP39 = _load_wordlist()


def _seed_spans(text: str) -> list[tuple[int, int]]:
    """Spans of 12+ BIP-39 words in a row."""
    lowered = text.lower()
    spans: list[tuple[int, int]] = []
    run, run_start, prev_end = 0, 0, None
    for match in WORD.finditer(lowered):
        if match.group(0) not in BIP39:
            if run >= SEED_MIN_WORDS:
                spans.append((run_start, prev_end))
            run = 0
        elif run and WORD_GAP.fullmatch(lowered[prev_end : match.start()]):
            run += 1
        else:
            if run >= SEED_MIN_WORDS:
                spans.append((run_start, prev_end))
            run, run_start = 1, match.start()
        prev_end = match.end()
    if run >= SEED_MIN_WORDS:
        spans.append((run_start, prev_end))
    return spans


def redact_secrets(text: str) -> tuple[str, list[str]]:
    """Remove private keys and seed phrases for good. Returns the text and what was removed."""
    found: list[str] = []

    def key(match: re.Match) -> str:
        found.append("private key")
        whole = match.group(0)
        start = match.start(1) - match.start(0)
        return whole[:start] + REDACTED_KEY + whole[start + len(match.group(1)) :]

    text = LABELED_KEY.sub(key, text)

    def token(match: re.Match) -> str:
        found.append("API token")
        if match.group(1):  # "Bearer xyz": keep the word, drop the token
            return match.group(0)[: match.start(1) - match.start(0)] + REDACTED_TOKEN
        return REDACTED_TOKEN

    text = API_TOKEN.sub(token, text)
    for start, end in reversed(_seed_spans(text)):
        found.append("seed phrase")
        text = text[:start] + REDACTED_SEED + text[end:]
    return text, found


# ---- tokens ---------------------------------------------------------------------

TOKEN = re.compile(r"<([A-Z][A-Z_]*)_(\d{1,6})>")
# The same token inside JSON text, where < and > may arrive as \u003c and \u003e.
JSON_TOKEN = re.compile(r"(?:<|\\u003[cC])([A-Z][A-Z_]*)_(\d{1,6})(?:>|\\u003[eE])")
OPENERS = ("<", "\\u003c", "\\u003C")
TOKEN_BODY = re.compile(r"[A-Z][A-Z_]*\d{0,6}")
MAX_TOKEN = 48
CASE_FREE = {"ETH_ADDRESS", "ETH_HASH", "ENS_NAME", "EMAIL_ADDRESS", "PRIVATE_WORD"}


class Table:
    """value <-> token, kept in a 0600 file so tokens are the same across turns and restarts."""

    def __init__(self, path: Path = TABLE_PATH) -> None:
        self.path = path
        self.token_to_real: dict[str, str] = {}
        self.real_to_token: dict[tuple[str, str], str] = {}
        self.counter = 0
        if path.exists():
            data = json.loads(path.read_text())
            for token, real in data.get("tokens", {}).items():
                self._add(token, real)

    @staticmethod
    def _key(entity: str, real: str) -> tuple[str, str]:
        return entity, real.lower() if entity in CASE_FREE else real

    def _add(self, token: str, real: str) -> None:
        match = TOKEN.fullmatch(token)
        if not match:
            return
        self.token_to_real[token] = real
        self.real_to_token[self._key(match.group(1), real)] = token
        self.counter = max(self.counter, int(match.group(2)))

    def token_for(self, entity: str, real: str) -> str:
        key = self._key(entity, real)
        if key not in self.real_to_token:
            self.counter += 1
            self._add(f"<{entity}_{self.counter}>", real)
            self._save()
        return self.real_to_token[key]

    def _save(self) -> None:
        self.path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        fd, tmp = tempfile.mkstemp(dir=self.path.parent, prefix=".table-")
        with os.fdopen(fd, "w") as f:  # mkstemp makes it 0600
            json.dump({"tokens": self.token_to_real}, f, indent=1)
        os.replace(tmp, self.path)

    def restore(self, text: str, json_escaped: bool = False) -> str:
        pattern = JSON_TOKEN if json_escaped else TOKEN

        def back(match: re.Match) -> str:
            real = self.token_to_real.get(f"<{match.group(1)}_{match.group(2)}>")
            if real is None:
                return match.group(0)
            return json.dumps(real, ensure_ascii=False)[1:-1] if json_escaped else real

        return pattern.sub(back, text)


def _could_start_token(tail: str) -> bool:
    """True if `tail` (with no closing bracket yet) could be the beginning of a token."""
    for opener in OPENERS:
        if len(tail) <= len(opener):
            if opener.startswith(tail):
                return True
        elif tail.startswith(opener) and TOKEN_BODY.fullmatch(tail[len(opener) :]):
            return True
    return False


def hold_from(text: str) -> int:
    """Index where a possibly unfinished token starts at the end of `text` (len(text) if none)."""
    for i in range(max(0, len(text) - MAX_TOKEN), len(text)):
        if text[i] in "<\\" and _could_start_token(text[i:]):
            return i
    return len(text)


# ---- finding values (Presidio) --------------------------------------------------

ADDRESS = r"(?<![0-9A-Za-z])0x[0-9a-fA-F]{40}(?![0-9A-Za-z])"
HASH64 = r"(?<![0-9A-Za-z])0x[0-9a-fA-F]{64}(?![0-9A-Za-z])"
ENS = r"(?<![A-Za-z0-9.\-])[a-z0-9][a-z0-9\-]*(?:\.[a-z0-9\-]+)*\.eth(?![A-Za-z0-9\-])"


class Words:
    """~/.mask-proxy/words.txt: one private word or phrase per line, # for comments."""

    def __init__(self, path: Path = WORDS_PATH) -> None:
        self.path = path
        self.mtime = -2.0
        self.recognizer: PatternRecognizer | None = None

    def refresh(self) -> bool:
        """Re-read the file if it changed. True if it did."""
        try:
            mtime = self.path.stat().st_mtime
        except FileNotFoundError:
            mtime = -1.0
        if mtime == self.mtime:
            return False
        self.mtime = mtime
        words = []
        if mtime >= 0:
            words = [w.strip() for w in self.path.read_text().splitlines()]
            words = [w for w in words if w and not w.startswith("#")]
        self.recognizer = (
            PatternRecognizer(supported_entity="PRIVATE_WORD", deny_list=words, global_regex_flags=re.IGNORECASE)
            if words
            else None
        )
        return True


def _phone_ok(value: str) -> bool:
    """Presidio's phone recognizer also hits bare digit runs such as timestamps: keep only
    numbers written like phone numbers (a leading + or separators)."""
    return value.startswith("+") or any(c in value for c in " -().")


class Finder:
    """Runs the Presidio recognizers. Pattern recognizers only, unless NER is asked for."""

    def __init__(self, words: Words, ner: bool) -> None:
        self.words = words
        self.fixed = [
            PatternRecognizer(supported_entity="ETH_HASH", patterns=[Pattern("hash64", HASH64, 1.0)]),
            PatternRecognizer(supported_entity="ETH_ADDRESS", patterns=[Pattern("address", ADDRESS, 1.0)]),
            PatternRecognizer(supported_entity="ENS_NAME", patterns=[Pattern("ens", ENS, 0.9)]),
            EmailRecognizer(),
            PhoneRecognizer(),
        ]
        self.analyzer = None
        if ner:
            from presidio_analyzer import AnalyzerEngine
            from presidio_analyzer.nlp_engine import NlpEngineProvider

            nlp = NlpEngineProvider(
                nlp_configuration={
                    "nlp_engine_name": "spacy",
                    "models": [{"lang_code": "en", "model_name": os.environ.get("MASK_NER_MODEL", "en_core_web_sm")}],
                }
            ).create_engine()
            self.analyzer = AnalyzerEngine(nlp_engine=nlp, supported_languages=["en"])

    def find(self, text: str, typed: bool, amounts: bool | None = None) -> list[RecognizerResult]:
        recognizers = list(self.fixed)
        if self.words.recognizer is not None:
            recognizers.append(self.words.recognizer)
        results: list[RecognizerResult] = []
        for recognizer in recognizers:
            for r in recognizer.analyze(text, entities=recognizer.supported_entities, nlp_artifacts=None) or []:
                if r.entity_type == "PHONE_NUMBER" and not _phone_ok(text[r.start : r.end]):
                    continue
                results.append(r)
        if typed if amounts is None else amounts:
            results += find_amounts(text)
        if typed and self.analyzer is not None and text.strip():
            results += self.analyzer.analyze(text=text, language="en", entities=["PERSON"], score_threshold=0.8)
        return results


# ---- amounts (typed text only) --------------------------------------------------

DEFAULT_UNITS = (
    "eth,ether,gwei,wei,weth,"            # Ethereum
    "btc,bitcoin,sat,sats,satoshi,wbtc,"  # Bitcoin
    "usdc,usdt,dai,sol,matic,pol,bnb"     # common tokens
)
AMOUNT_UNITS = [u.strip() for u in os.environ.get("MASK_AMOUNT_UNITS", DEFAULT_UNITS).split(",") if u.strip()]


def _unit_pattern(unit: str) -> str:
    """A unit in any case, with a plural s; long names also forgive a typo of up to two
    extra letters at the end ("bitcoine", "satoshis")."""
    tail = r"[a-z]{0,2}" if len(unit) >= 7 else r"s?"
    return re.escape(unit) + tail


# Only a number written with a unit counts ("5 eth", "0.2 BTC", "3 bitcoine", "10usdc"); a
# number on its own is never masked. The number only is replaced, so a reply can use the
# placeholder where a bare number is needed (pay(to, <AMOUNT_1>)); the unit stays visible.
AMOUNT = re.compile(
    r"(?<![\w.])(\d+(?:[.,]\d+)*|\.\d+)(?=\s*(?:"
    + "|".join(_unit_pattern(u) for u in sorted(AMOUNT_UNITS, key=len, reverse=True))
    + r")(?![A-Za-z0-9]))",
    re.IGNORECASE,
)
# Context Claude Code puts inside user messages (CLAUDE.md, reminders, MCP notes): not typed by you.
REMINDER = re.compile(r"<system-reminder>.*?(?:</system-reminder>|\Z)", re.DOTALL)


def find_amounts(text: str) -> list[RecognizerResult]:
    if not AMOUNT_UNITS:
        return []
    skip = [m.span() for m in REMINDER.finditer(text)]
    return [
        RecognizerResult(entity_type="AMOUNT", start=m.start(1), end=m.end(1), score=1.0)
        for m in AMOUNT.finditer(text)
        if not any(s <= m.start(1) < e for s, e in skip)
    ]


def _pick(results: Iterable[RecognizerResult], text: str) -> list[RecognizerResult]:
    """Non-overlapping spans: longer first, then the stronger recognizer. Skips our own tokens."""
    priority = {"PRIVATE_WORD": 0, "ETH_HASH": 1, "ETH_ADDRESS": 2, "EMAIL_ADDRESS": 3, "ENS_NAME": 4}
    taken: list[tuple[int, int]] = [m.span() for m in TOKEN.finditer(text)]
    taken += [(m.start(), m.end()) for m in re.finditer(r"\[REDACTED_[A-Z_]+\]", text)]
    chosen: list[RecognizerResult] = []
    for r in sorted(results, key=lambda r: (-(r.end - r.start), priority.get(r.entity_type, 9), r.start)):
        if r.end <= r.start or any(r.start < e and s < r.end for s, e in taken):
            continue
        taken.append((r.start, r.end))
        chosen.append(r)
    return sorted(chosen, key=lambda r: r.start)


# ---- the masker -----------------------------------------------------------------


class Masker:
    def __init__(self, table: Table | None = None, words: Words | None = None, ner: bool | None = None) -> None:
        self.table = table or Table()
        self.words = words or Words()
        if ner is None:
            ner = os.environ.get("MASK_NER", "") == "1"
        self.finder = Finder(self.words, ner)
        self.cache: OrderedDict[tuple[str, bool, bool], tuple[str, tuple[str, ...], int]] = OrderedDict()
        self.add_note = os.environ.get("MASK_NOTE", "1") != "0"
        # Replies this gateway restored: what Claude Code got -> what Anthropic sent. When Claude
        # Code sends a reply back as history, Anthropic gets its own placeholder version again,
        # so values masked only in typed text (amounts) don't go out in clear on later turns.
        self.replies: OrderedDict[tuple[str, str], object] = OrderedDict()

    # -- text --

    def mask_text(self, text: str, typed: bool = False, amounts: bool | None = None) -> tuple[str, list[str], int]:
        """Returns (masked text, secrets redacted, values masked). Cached: Claude Code resends
        the whole conversation every turn, so almost every block was seen last turn."""
        if not text:
            return text, [], 0
        if self.words.refresh():
            self.cache.clear()
        amounts = typed if amounts is None else amounts
        key = (text, typed, amounts)
        hit = self.cache.get(key)
        if hit is not None:
            self.cache.move_to_end(key)
            return hit[0], list(hit[1]), hit[2]
        clean, secrets = redact_secrets(text)
        out, last, n = [], 0, 0
        for r in _pick(self.finder.find(clean, typed, amounts), clean):
            out.append(clean[last : r.start])
            out.append(self.table.token_for(r.entity_type, clean[r.start : r.end]))
            last, n = r.end, n + 1
        out.append(clean[last:])
        masked = "".join(out)
        self.cache[key] = (masked, tuple(secrets), n)
        if len(self.cache) > 20000:
            self.cache.popitem(last=False)
        return masked, secrets, n

    def _mask_value(self, value, stats: dict, typed: bool = False, amounts: bool | None = None):
        """Mask every string inside a JSON value (tool_use input)."""
        if isinstance(value, str):
            masked, secrets, n = self.mask_text(value, typed, amounts)
            stats["secrets"] += secrets
            stats["masked"] += n
            return masked
        if isinstance(value, list):
            return [self._mask_value(v, stats, typed, amounts) for v in value]
        if isinstance(value, dict):
            return {k: self._mask_value(v, stats, typed, amounts) for k, v in value.items()}
        return value

    def _mask_blocks(self, content, stats: dict, typed: bool, assistant: bool = False):
        if isinstance(content, str):
            if assistant:
                content = self.replies.get(("text", content), content)
            return self._mask_value(content, stats, typed, amounts=typed or assistant)
        if not isinstance(content, list):
            return content
        for block in content:
            if not isinstance(block, dict):
                continue
            kind = block.get("type")
            if kind == "text" and isinstance(block.get("text"), str):
                if assistant:
                    block["text"] = self.replies.get(("text", block["text"]), block["text"])
                # amounts: in what you typed, and in Claude's own text (it repeats your amounts)
                block["text"] = self._mask_value(block["text"], stats, typed, amounts=typed or assistant)
            elif kind == "tool_use" and "input" in block:
                if assistant:
                    block["input"] = copy.deepcopy(self.replies.get(("tool", _canon(block["input"])), block["input"]))
                block["input"] = self._mask_value(block["input"], stats)
            elif kind == "tool_result" and "content" in block:
                block["content"] = self._mask_blocks(block["content"], stats, typed=False)
            elif kind == "document" and isinstance(block.get("source"), dict) and block["source"].get("type") == "text":
                block["source"]["data"] = self._mask_value(block["source"].get("data", ""), stats)
            # thinking, redacted_thinking, image, server tool results: left as they are
        return content

    def mask_request(self, data: dict) -> dict:
        """Mask an Anthropic /v1/messages body in place. Returns counts for the log."""
        stats = {"secrets": [], "masked": 0}
        if "system" in data:
            data["system"] = self._mask_blocks(data["system"], stats, typed=False)
        for message in data.get("messages") or []:
            if isinstance(message, dict) and "content" in message:
                typed = message.get("role") == "user"
                assistant = message.get("role") == "assistant"
                message["content"] = self._mask_blocks(message["content"], stats, typed, assistant)
        if self.add_note and data.get("messages"):
            self._add_note(data)
        return stats

    @staticmethod
    def _add_note(data: dict) -> None:
        system = data.get("system")
        block = {"type": "text", "text": PLACEHOLDER_NOTE}
        if system is None or system == "":
            data["system"] = [block]
        elif isinstance(system, str):
            data["system"] = [{"type": "text", "text": system}, block]
        elif isinstance(system, list):
            system.append(block)

    # -- replies --

    def restore_value(self, value):
        if isinstance(value, str):
            return self.table.restore(value)
        if isinstance(value, list):
            return [self.restore_value(v) for v in value]
        if isinstance(value, dict):
            return {k: self.restore_value(v) for k, v in value.items()}
        return value

    def restore_message(self, message: dict) -> dict:
        """A whole (non-streamed) Anthropic message: text and tool_use input. Not thinking."""
        for block in message.get("content") or []:
            if not isinstance(block, dict):
                continue
            if block.get("type") == "text" and isinstance(block.get("text"), str):
                upstream = block["text"]
                block["text"] = self.table.restore(upstream)
                self._remember(("text", block["text"]), upstream)
            elif block.get("type") == "tool_use" and "input" in block:
                upstream = copy.deepcopy(block["input"])
                block["input"] = self.restore_value(block["input"])
                self._remember(("tool", _canon(block["input"])), upstream)
        return message

    def remember_stream(self, blocks: list[dict]) -> None:
        """Record a streamed reply's blocks (SseRestorer.blocks()) for later turns."""
        for b in blocks:
            if b["upstream"] == b["delivered"]:
                continue
            if b["kind"] == "text":
                self._remember(("text", b["delivered"]), b["upstream"])
            elif b["kind"] == "tool_use":
                try:
                    up, down = json.loads(b["upstream"]), json.loads(b["delivered"])
                except ValueError:
                    continue
                self._remember(("tool", _canon(down)), up)

    def _remember(self, key: tuple[str, str], upstream) -> None:
        if key[1] == (upstream if key[0] == "text" else _canon(upstream)):
            return  # nothing was restored in it
        self.replies[key] = upstream
        self.replies.move_to_end(key)
        if len(self.replies) > 5000:
            self.replies.popitem(last=False)

    # -- proof --

    def private_values(self) -> list[tuple[str, str]]:
        """(token, real value) for everything ever masked."""
        return list(self.table.token_to_real.items())

    def leaks(self, sent: str) -> list[str]:
        """Placeholders whose real value still appears in `sent` (should always be empty)."""
        found = []
        lowered = sent.lower()
        outside_context = REMINDER.sub(" ", sent)
        for token, real in self.table.token_to_real.items():
            if token.startswith("<AMOUNT_"):
                # a bare number is everywhere (line numbers, other placeholders): an amount
                # leaks only when written as an amount, outside the context we leave alone
                if any(m.group(1).replace(",", "") == real.replace(",", "") for m in AMOUNT.finditer(outside_context)):
                    found.append(token)
                continue
            needle = real.lower()
            start = 0
            while (i := lowered.find(needle, start)) >= 0:
                before = lowered[i - 1] if i else " "
                after = lowered[i + len(needle)] if i + len(needle) < len(lowered) else " "
                if not (before.isalnum() or after.isalnum()):
                    found.append(token)
                    break
                start = i + 1
        return found

    def tokens_in(self, text: str) -> list[tuple[str, str]]:
        """Known placeholders in `text`, with their real values, in order, once each."""
        seen: dict[str, str] = {}
        for match in JSON_TOKEN.finditer(text):
            token = f"<{match.group(1)}_{match.group(2)}>"
            if token in self.table.token_to_real:
                seen.setdefault(token, self.table.token_to_real[token])
        return list(seen.items())

    def stream_restorer(self) -> SseRestorer:
        return SseRestorer(self.table)


# ---- streamed replies -----------------------------------------------------------


class SseRestorer:
    """Restores tokens in an Anthropic event stream, fed in arbitrary byte pieces.

    A token can be split over deltas ("<ETH_ADD" then "RESS_1>"), so each text or tool_use
    block keeps back a tail that could be the start of a token, and glues it to its next
    delta. The tail is flushed, restored, just before the block's content_block_stop.
    Thinking and signature deltas pass through untouched.
    """

    def __init__(self, table: Table) -> None:
        self.table = table
        self.buf = b""
        self.kinds: dict[int, str] = {}  # block index -> "text" | "tool_use" | other
        self.carry: dict[int, str] = {}
        self.restored = 0
        # For the proof log: per block, what Anthropic sent and what Claude Code got.
        self.names: dict[int, str] = {}
        self.upstream: dict[int, str] = {}
        self.delivered: dict[int, str] = {}

    def blocks(self) -> list[dict]:
        """Text and tool_use blocks of the reply, as Anthropic sent them and as delivered."""
        return [
            {"kind": self.kinds[i], "name": self.names.get(i, ""), "upstream": self.upstream.get(i, ""),
             "delivered": self.delivered.get(i, "")}
            for i in sorted(self.kinds)
            if self.kinds[i] in ("text", "tool_use")
        ]

    def feed(self, chunk: bytes | str) -> bytes:
        if isinstance(chunk, str):
            chunk = chunk.encode()
        self.buf += chunk.replace(b"\r\n", b"\n")
        out = []
        while (end := self.buf.find(b"\n\n")) >= 0:
            frame, self.buf = self.buf[:end], self.buf[end + 2 :]
            out.append(self._frame(frame))
        return b"".join(out)

    def finish(self) -> bytes:
        out = [self._frame(self.buf)] if self.buf.strip() else []
        self.buf = b""
        for index in list(self.carry):
            out.append(self._flush(index))
        return b"".join(out)

    @staticmethod
    def _event(name: str, payload: dict) -> bytes:
        return f"event: {name}\ndata: {json.dumps(payload, ensure_ascii=False, separators=(',', ':'))}\n\n".encode()

    def _restore(self, text: str, json_escaped: bool) -> str:
        restored = self.table.restore(text, json_escaped)
        if restored != text:
            self.restored += 1
        return restored

    def _flush(self, index: int) -> bytes:
        tail = self.carry.pop(index, "")
        if not tail:
            return b""
        if self.kinds.get(index) == "tool_use":
            delta = {"type": "input_json_delta", "partial_json": self._restore(tail, True)}
        else:
            delta = {"type": "text_delta", "text": self._restore(tail, False)}
        self.delivered[index] = self.delivered.get(index, "") + delta.get("text", delta.get("partial_json", ""))
        return self._event("content_block_delta", {"type": "content_block_delta", "index": index, "delta": delta})

    def _frame(self, frame: bytes) -> bytes:
        event, data = None, None
        for line in frame.split(b"\n"):
            if line.startswith(b"event:"):
                event = line[6:].strip().decode()
            elif line.startswith(b"data:"):
                data = line[5:].strip()
        try:
            payload = json.loads(data) if data else None
        except ValueError:
            payload = None
        if not isinstance(payload, dict):
            return frame + b"\n\n"
        kind = payload.get("type") or event
        index = payload.get("index")

        if kind == "content_block_start" and isinstance(index, int):
            block = payload.get("content_block") or {}
            self.kinds[index] = block.get("type", "")
            if block.get("type") == "tool_use":
                self.names[index] = block.get("name", "")
            if block.get("type") == "tool_use" and block.get("input"):
                block["input"] = _restore_json_value(self.table, block["input"])
                return self._event(event or kind, payload)
            if block.get("type") == "text" and block.get("text"):
                block["text"] = self._restore(block["text"], False)
                return self._event(event or kind, payload)
            return frame + b"\n\n"

        if kind == "content_block_delta" and isinstance(index, int):
            delta = payload.get("delta") or {}
            field = {"text_delta": "text", "input_json_delta": "partial_json"}.get(delta.get("type"))
            if field is None or not isinstance(delta.get(field), str):
                return frame + b"\n\n"  # thinking_delta, signature_delta, citations, ...
            json_escaped = field == "partial_json"
            self.upstream[index] = self.upstream.get(index, "") + delta[field]
            text = self.carry.pop(index, "") + delta[field]
            restored = self._restore(text, json_escaped)
            cut = hold_from(restored)
            if cut < len(restored):
                self.carry[index] = restored[cut:]
            if cut == 0:
                return b""  # all of it may be the start of a token: wait for more
            delta[field] = restored[:cut]
            self.delivered[index] = self.delivered.get(index, "") + restored[:cut]
            return self._event(event or kind, payload)

        if kind == "content_block_stop" and isinstance(index, int):
            return self._flush(index) + frame + b"\n\n"

        return frame + b"\n\n"


def _restore_json_value(table: Table, value):
    if isinstance(value, str):
        return table.restore(value)
    if isinstance(value, list):
        return [_restore_json_value(table, v) for v in value]
    if isinstance(value, dict):
        return {k: _restore_json_value(table, v) for k, v in value.items()}
    return value


def _canon(value) -> str:
    return json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":"))


def summary(stats: dict) -> str:
    parts = []
    if stats["masked"]:
        parts.append(f"masked {stats['masked']} value(s)")
    if stats["secrets"]:
        parts.append("redacted " + ", ".join(sorted(set(stats["secrets"]))))
    return "; ".join(parts)


__all__ = ["Masker", "SseRestorer", "Table", "Words", "redact_secrets", "hold_from", "summary", "PLACEHOLDER_NOTE"]
