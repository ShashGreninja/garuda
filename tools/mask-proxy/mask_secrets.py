"""mitmproxy addon: keep wallet secrets away from the AI provider.

For requests to *.googleapis.com:

  BLOCK (the request is never sent; the app gets an error instead):
    - a private key next to a label: "private key", "privkey", "secret key",
      "signing key", "pk", or an env-style NAME_KEY= assignment, followed by
      64 hex characters (with or without 0x);
    - a seed phrase: 12 or more BIP-39 words in a row.
    A secret should never reach an AI, not even disguised. If it is already in
    the chat history, the app resends it every turn: start a new chat.

  MASK (swapped for a same-length fake, swapped back in the reply):
    - addresses, 0x + 40 hex   ->  0xfa4e000000000000000000000000000000000001
    - 0x + 64 hex (tx hashes, or a key pasted without a label)
                               ->  0xfa64000000000000000000000000000000000000000000000000000000000002

Same-length fakes work inside binary (protobuf) bodies too and still look
real to the model. Replies stream in pieces; a tail that could be the start of
a fake (at most 65 bytes) is held back until the next piece arrives.

Not caught: raw 64-hex without 0x and without a label (too many file hashes
look like that), and secrets in other formats (passwords, API keys).

The fake <-> real mapping is saved to ~/.mask-proxy/table.json (override with
MASK_TABLE), readable only by you. Restored values come back in lowercase.

Load it after stream_responses.py and before dump_prompts.py:

    mitmweb --listen-port 8080 -s tools/mask-proxy/stream_responses.py \
        -s tools/mask-proxy/mask_secrets.py -s tools/mask-proxy/dump_prompts.py
"""

import hashlib
import json
import os
import re
from collections.abc import Callable
from pathlib import Path

from mitmproxy import ctx, http

HOST_SUFFIXES = (".googleapis.com",)  # only AI traffic; never your RPC node or GitHub
TABLE_PATH = Path(os.environ.get("MASK_TABLE", Path.home() / ".mask-proxy" / "table.json"))

# ---- what to look for -------------------------------------------------------

# "Starts a new word": no letter or digit before it, or a JSON escape such as \n
# (in a JSON body a line break is the two characters \ and n, so a value at the
# start of a line would otherwise look glued to the letter n).
STARTS_WORD = rb"(?:(?<![0-9A-Za-z\\])|(?<=\\[ntr]))"  # never right after a lone backslash

# One pass, 64-hex tried first so an address pattern never bites into a longer value.
# Text/JSON bodies: the value must stand alone (no letters or digits glued to it).
MASKABLE_TEXT = re.compile(STARTS_WORD + rb"0x(?:[0-9a-fA-F]{64}|[0-9a-fA-F]{40})(?![0-9A-Za-z])")
# Binary (protobuf) bodies: the byte before a string is its length and the byte after
# is the next field's tag, and either can look like a letter or a hex digit
# (66 = 0x42 = "B", field 6 = 0x32 = "2"), so no boundary checks there.
MASKABLE_BINARY = re.compile(rb"0x(?:[0-9a-fA-F]{64}|[0-9a-fA-F]{40})")
LABELED_KEY = re.compile(
    rb"(?:(?i:priv(?:ate)?[\s_-]*key|secret[\s_-]*key|signing[\s_-]*key|(?<![a-z])pk)"
    rb"|[A-Z0-9_]*KEY\s*[=:])"
    rb"[^\n]{0,30}?(?<![0-9A-Za-z])((?:0x)?[0-9a-fA-F]{64})(?![0-9A-Za-z])"
)

WORDLIST_PATH = Path(__file__).with_name("bip39-english.txt")
WORDLIST_SHA256 = "2f5eed53a4727b4bf8880d8f3f199efc90e58503646d9ff8eff3a2ed3b24dbda"  # official BIP-39 list
WORD = re.compile(rb"[a-z]+")
# "abandon ability", "1. abandon 2. ability", ["abandon","ability"]. No ":" so a
# JSON key such as "text": (a BIP-39 word itself) never joins the phrase, and no
# "-" so command lines like "cargo run -- tag add food" don't either.
WORD_GAP = re.compile(rb"[\s,.;()\[\]\"'\\\d]{1,8}")  # \\ : quotes arrive JSON-escaped
SEED_MIN_WORDS = 12


def _load_wordlist() -> frozenset[bytes]:
    raw = WORDLIST_PATH.read_bytes()
    if hashlib.sha256(raw).hexdigest() != WORDLIST_SHA256:
        raise RuntimeError(f"{WORDLIST_PATH} is not the official BIP-39 English list")
    return frozenset(raw.split())


BIP39 = _load_wordlist()

# ---- private words (names, payees, ...) ------------------------------------
# One word or phrase per line in ~/.mask-proxy/words.txt (override with MASK_WORDS).
# Line N is sent to Google as [MASKED_N] and restored in the reply. Matching
# ignores case; longer entries win, so "Huzaim Zaoraiz" is replaced before
# "Huzaim". Only JSON/text bodies are changed, because a token has a different
# length than the word and would corrupt a binary (protobuf) body.

WORDS_PATH = Path(os.environ.get("MASK_WORDS", Path.home() / ".mask-proxy" / "words.txt"))
TOKEN_HEAD = b"[MASKED_"
TOKEN = re.compile(rb"\[MASKED_(\d{1,4})\]")


class Words:
    def __init__(self) -> None:
        self.mtime = -1.0
        self.by_token: dict[bytes, bytes] = {}  # b"[MASKED_1]" -> b"Huzaim Zaoraiz Kalimuddin"
        self.pattern: re.Pattern | None = None
        self.token_for: dict[bytes, bytes] = {}  # lowercased word -> token

    def refresh(self) -> None:
        """Re-read the file whenever it changes, so edits apply without a restart."""
        try:
            mtime = WORDS_PATH.stat().st_mtime
        except FileNotFoundError:
            self.mtime, self.by_token, self.pattern, self.token_for = -1.0, {}, None, {}
            return
        if mtime == self.mtime:
            return
        self.mtime = mtime
        lines = [line.strip() for line in WORDS_PATH.read_text().splitlines()]
        self.by_token, self.token_for = {}, {}
        for n, word in enumerate(lines, start=1):
            if word and not word.startswith("#"):
                token = f"[MASKED_{n}]".encode()
                self.by_token[token] = word.encode()
                self.token_for[word.lower().encode()] = token
        words = sorted(self.token_for, key=len, reverse=True)
        self.pattern = (
            re.compile(STARTS_WORD + b"(?:" + b"|".join(re.escape(w) for w in words) + b")(?![0-9A-Za-z])",
                       re.IGNORECASE)
            if words else None
        )

    def mask(self, body: bytes) -> tuple[bytes, int]:
        if self.pattern is None:
            return body, 0
        return self.pattern.subn(lambda m: self.token_for[m.group(0).lower()], body)

    def restore(self, data: bytes) -> tuple[bytes, int]:
        if not self.by_token:
            return data, 0
        return TOKEN.subn(lambda m: self.by_token.get(m.group(0), m.group(0)), data)


WORDS = Words()

# ---- fakes ------------------------------------------------------------------

FAKE_KINDS = ((b"0xfa4e", 42), (b"0xfa64", 66))  # (head, total length)
FAKE = re.compile(rb"0x(?:fa4e[0-9a-fA-F]{36}|fa64[0-9a-fA-F]{60})", re.IGNORECASE)
HEX = frozenset(b"0123456789abcdefABCDEF")

# ---- emails -----------------------------------------------------------------
# Any email address in a JSON/text request is sent as [EMAIL_n] and restored in
# the reply. The mapping lives in the same table file as the address fakes.
EMAIL = re.compile(
    rb"(?:(?<![A-Za-z0-9._%+\-\\])|(?<=\\[ntr]))[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}(?![A-Za-z0-9-])"
)
EMAIL_TOKEN = re.compile(rb"\[EMAIL_\d{1,4}\]")
TOKEN_HEADS = (TOKEN_HEAD, b"[EMAIL_")


def _is_google(flow: http.HTTPFlow) -> bool:
    return flow.request.pretty_host.endswith(HOST_SUFFIXES)


def _could_start_fake(tail: bytes) -> bool:
    """True if `tail` (shorter than a whole fake or token) could be the beginning of one."""
    for token_head in TOKEN_HEADS:
        if len(tail) <= len(token_head):
            if tail == token_head[: len(tail)]:
                return True
        elif tail.startswith(token_head) and tail[len(token_head):].isdigit() \
                and len(tail) <= len(token_head) + 4:
            return True
    for head, total in FAKE_KINDS:
        if len(tail) >= total:
            continue
        start = tail[: len(head)]
        if start.lower() == head[: len(start)] and all(b in HEX for b in tail[len(head):]):
            return True
    return False


def _hold_from(data: bytes) -> int:
    longest = max(total for _, total in FAKE_KINDS)
    for i in range(max(len(data) - (longest - 1), 0), len(data)):
        if _could_start_fake(data[i:]):
            return i
    return len(data)


def _has_seed_phrase(body: bytes) -> bool:
    text = body.lower().replace(b"\\n", b" ").replace(b"\\r", b" ").replace(b"\\t", b" ")
    run, prev_end = 0, None
    for match in WORD.finditer(text):
        word = match.group(0)
        if word not in BIP39:
            run = 0
        elif run and WORD_GAP.fullmatch(text[prev_end:match.start()]):
            run += 1
        else:
            run = 1
        prev_end = match.end()
        if run >= SEED_MIN_WORDS:
            return True
    return False


class MaskSecrets:
    def __init__(self) -> None:
        self.real_to_fake: dict[str, str] = {}
        if TABLE_PATH.exists():
            self.real_to_fake = json.loads(TABLE_PATH.read_text())
        self.fake_to_real = {fake: real for real, fake in self.real_to_fake.items()}

    def _save(self) -> None:
        TABLE_PATH.parent.mkdir(parents=True, exist_ok=True)
        fd = os.open(TABLE_PATH, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w") as f:
            json.dump(self.real_to_fake, f, indent=2)

    def fake_for(self, real: str) -> str:
        key = real.lower()
        if key not in self.real_to_fake:
            head = "fa4e" if len(key) == 42 else "fa64"
            fake = "0x" + head + format(len(self.real_to_fake) + 1, f"0{len(key) - 6}x")
            self.real_to_fake[key] = fake
            self.fake_to_real[fake] = key
            self._save()
        return self.real_to_fake[key]

    def token_for_email(self, email: str) -> str:
        key = email.lower()
        if key not in self.real_to_fake:
            token = f"[EMAIL_{len(self.real_to_fake) + 1}]"
            self.real_to_fake[key] = token
            self.fake_to_real[token] = key
            self._save()
        return self.real_to_fake[key]

    def _restore(self, data: bytes, lengths_may_change: bool) -> tuple[bytes, int]:
        """Swap every fake/token in `data` back to its real value."""
        count = 0

        def back(match: re.Match) -> bytes:
            nonlocal count
            key = match.group(0).decode()
            real = self.fake_to_real.get(key.lower()) or self.fake_to_real.get(key)
            if real is None:
                return match.group(0)
            count += 1
            return real.encode()

        data = FAKE.sub(back, data)  # same length: always safe
        if lengths_may_change:
            data = EMAIL_TOKEN.sub(back, data)
            data, n = WORDS.restore(data)
            count += n
        return data, count

    # ---- outgoing: block, then mask ------------------------------------------

    def _secret_in(self, body: bytes) -> str | None:
        for match in LABELED_KEY.finditer(body):
            value = match.group(1).decode().lower()
            if value not in self.fake_to_real:
                return "a private key"
        if _has_seed_phrase(body):
            return "a seed phrase"
        return None

    def _block(self, flow: http.HTTPFlow, what: str) -> None:
        message = (
            f"Blocked by your local mask proxy: this request contains {what}, so it was not sent. "
            "Remove it. If it is already in this chat, start a new chat."
        )
        flow.response = http.Response.make(
            400,
            json.dumps({"error": {"code": 400, "status": "INVALID_ARGUMENT", "message": message}}),
            {"Content-Type": "application/json"},
        )
        ctx.log.warn(f"[block] {flow.request.pretty_host}: {what} found, request NOT sent")

    def request(self, flow: http.HTTPFlow) -> None:
        if not _is_google(flow):
            return
        # Ask for an uncompressed reply: gzip chunks could not be unmasked on the fly.
        flow.request.headers["accept-encoding"] = "identity"

        body = flow.request.get_content()  # un-gzipped
        if not body:
            return

        secret = self._secret_in(body)
        if secret:
            self._block(flow, secret)
            return

        is_text = body.lstrip()[:1] in (b"{", b"[")
        WORDS.refresh()
        if is_text:
            # Emails first, so a name inside an email is replaced as part of the email.
            body, n_emails = EMAIL.subn(lambda m: self.token_for_email(m.group(0).decode()).encode(), body)
            body, n_words = WORDS.mask(body)
            if n_emails or n_words:
                flow.request.set_content(body)
                ctx.log.info(f"[mask] {flow.request.pretty_host}: masked {n_emails} email(s), "
                             f"{n_words} private word(s) from words.txt")

        if b"0x" not in body:
            return
        swapped: list[str] = []

        def replace(match: re.Match) -> bytes:
            found = match.group(0).decode()
            if found.lower() in self.fake_to_real:
                return match.group(0)  # already masked
            fake = self.fake_for(found)
            swapped.append(fake)
            return fake.encode()

        masked = (MASKABLE_TEXT if is_text else MASKABLE_BINARY).sub(replace, body)
        if swapped:
            flow.request.set_content(masked)  # re-gzips if needed, fixes Content-Length
            kinds = {"0xfa4e": "address", "0xfa64": "64-hex value"}
            counts: dict[str, int] = {}
            for fake in set(swapped):
                kind = kinds[fake[:6]]
                counts[kind] = counts.get(kind, 0) + 1
            summary = ", ".join(f"{n} {kind}(s)" for kind, n in counts.items())
            ctx.log.info(f"[mask] {flow.request.pretty_host}: masked {summary}")

    # ---- incoming: unmask ----------------------------------------------------

    def responseheaders(self, flow: http.HTTPFlow) -> None:
        if not _is_google(flow):
            return
        encoding = flow.response.headers.get("content-encoding", "identity").lower()
        if encoding not in ("", "identity"):
            ctx.log.warn(f"[unmask] {flow.request.pretty_host}: reply is {encoding}-compressed, left as is")
            return
        # A restored word has a different length than its token: only safe in text
        # replies with no fixed Content-Length (Gemini's event stream is chunked).
        ctype = flow.response.headers.get("content-type", "").lower()
        no_length = "content-length" not in flow.response.headers
        words_ok = ("event-stream" in ctype or "json" in ctype or ctype.startswith("text/")) and no_length
        from_google: list[bytes] = []
        flow.metadata["from_google"] = from_google
        if "event-stream" in ctype and no_length:
            flow.response.stream = self._sse_unmasker(flow.request.pretty_host, from_google)
        else:
            flow.response.stream = self._unmasker(flow.request.pretty_host, from_google, words_ok)

    def response(self, flow: http.HTTPFlow) -> None:
        """Keep the reply exactly as Google sent it (fakes included) for mitmweb's
        Response tab. It was already streamed to the app; this is only stored."""
        from_google = flow.metadata.get("from_google")
        if from_google is not None:
            flow.response.raw_content = b"".join(from_google)

    def _unmasker(self, host: str, from_google: list[bytes], words_ok: bool) -> Callable[[bytes], bytes]:
        """Plain replies: restore on raw bytes, holding back a tail that may be half a fake."""
        carry = b""
        restored = 0
        WORDS.refresh()

        def modify(chunk: bytes) -> bytes:
            nonlocal carry, restored
            from_google.append(chunk)
            data, n = self._restore(carry + chunk, words_ok)
            restored += n
            if chunk == b"":  # mitmproxy calls with b"" once the reply has ended
                carry = b""
                if restored:
                    ctx.log.info(f"[unmask] {host}: restored {restored} value(s)")
                return data
            cut = _hold_from(data)
            carry = data[cut:]
            return data[:cut]

        return modify

    def _sse_unmasker(self, host: str, from_google: list[bytes]) -> Callable[[bytes], bytes]:
        """Event-stream replies (Gemini): the model's text arrives split over many
        `data: {json}` events, and a token can be cut between two of them
        ("[MASKED" in one, "_1]" in the next). Work per event: keep the unfinished
        end of each text stream and glue it to the next event's text."""
        buf = b""
        carry = {"text": "", "thought": ""}  # model answer and model thinking are separate streams
        restored = 0
        wrapped = True  # cloudcode wraps candidates in {"response": ...}
        WORDS.refresh()

        def restore_text(text: str, final: bool) -> tuple[str, str]:
            nonlocal restored
            data, n = self._restore(text.encode(), True)
            restored += n
            cut = len(data) if final else _hold_from(data)
            return data[:cut].decode(errors="replace"), data[cut:].decode(errors="replace")

        def fix_payload(obj: dict) -> None:
            nonlocal wrapped
            wrapped = "response" in obj
            body = obj.get("response", obj)
            for cand in body.get("candidates") or []:
                final = bool(cand.get("finishReason"))
                for part in (cand.get("content") or {}).get("parts") or []:
                    if isinstance(part.get("text"), str):
                        key = "thought" if part.get("thought") else "text"
                        part["text"], carry[key] = restore_text(carry[key] + part["text"], final)

        def fix_event(event: bytes) -> bytes:
            nonlocal restored
            lines = []
            for line in event.split(b"\n"):
                if line.startswith(b"data:"):
                    try:
                        obj = json.loads(line[5:])
                    except ValueError:
                        obj = None
                    if isinstance(obj, dict):
                        fix_payload(obj)
                        line = b"data: " + json.dumps(obj, ensure_ascii=False, separators=(",", ":")).encode()
                    # tool calls and anything else that arrived whole in this event
                    line, n = self._restore(line, True)
                    restored += n
                lines.append(line)
            return b"\n".join(lines)

        def leftover_event() -> bytes:
            text = carry["text"] + carry["thought"]
            carry["text"] = carry["thought"] = ""
            if not text:
                return b""
            restored_text, _ = restore_text(text, True)
            body = {"candidates": [{"content": {"role": "model", "parts": [{"text": restored_text}]}}]}
            obj = {"response": body} if wrapped else body
            return b"data: " + json.dumps(obj, ensure_ascii=False).encode() + b"\n\n"

        def modify(chunk: bytes) -> bytes:
            nonlocal buf
            from_google.append(chunk)
            buf += chunk.replace(b"\r\n", b"\n")
            out = b""
            while (end := buf.find(b"\n\n")) >= 0:
                event, buf = buf[:end], buf[end + 2:]
                out += fix_event(event) + b"\n\n"
            if chunk == b"":  # end of reply
                if buf.strip():
                    out += fix_event(buf) + b"\n\n"
                buf = b""
                out += leftover_event()
                if restored:
                    ctx.log.info(f"[unmask] {host}: restored {restored} value(s)")
            return out

        return modify


addons = [MaskSecrets()]
