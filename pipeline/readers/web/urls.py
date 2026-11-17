"""Find the web addresses a user typed, with or without https://, and normalise them.

New in this pipeline (the source branch only took a full https:// URL on the command line).

What counts:
  - anything starting with https:// or http:// (http is upgraded: plain HTTP is never read);
  - anything starting with www.;
  - a bare name.tld[/path], when the ending is a real public suffix (tldextract's bundled
    Public Suffix List, no network) and the TLD is written in lower case.

What doesn't: e-mail addresses (a@acme.org), ENS names (vinay.eth: not a public suffix),
numbers and amounts (0.01, 1.5eth), version strings (v1.2.3), masked tokens (<ADDR_1>),
IP addresses, and file names whose ending is also a country code (notes.md, report.zip,
main.py) unless written with https://, www. or a path.

Normalising: lower-case host, trailing dot dropped, IDNA (a look-alike host such as
"раypal.com" becomes "xn--…", which is what the user is shown next to what they typed),
fragment dropped, trailing punctuation and unbalanced brackets stripped.
"""
from __future__ import annotations

import re
from dataclasses import dataclass
from urllib.parse import urlsplit, urlunsplit

from .fetch import _psl

# Endings that are file extensions far more often than sites when written bare.
FILE_LIKE = {"md", "py", "rs", "sh", "zip", "mov", "cc", "pl", "ps", "rb", "go", "so", "ts", "js", "sql", "csv"}
_TOKEN = re.compile(r"[^\s<>\"'`]+")
_SCHEME = re.compile(r"^(https?)://", re.I)
_LABEL = re.compile(r"^(?!-)[0-9a-z¡-￿-]{1,63}(?<!-)$", re.I)
_TRAIL = ".,;:!?'\""


@dataclass(frozen=True)
class FoundUrl:
    start: int          # span in the text
    end: int
    raw: str            # as typed
    url: str            # normalised https:// URL (ASCII host)
    host: str           # ASCII (IDNA) host
    shown: str          # host as typed, for the user (Unicode)

    @property
    def lookalike(self) -> bool:
        """The host has non-ASCII letters (shown to the user with its xn-- form)."""
        return self.shown != self.host


def _strip_edges(token: str) -> tuple[str, int, int]:
    """Drop leading brackets and trailing punctuation / unbalanced brackets; return the
    token and how much was cut from each side."""
    left = 0
    while token and token[0] in "([{":
        token, left = token[1:], left + 1
    right = 0
    while token:
        last = token[-1]
        if last in _TRAIL:
            token, right = token[:-1], right + 1
        elif last in ")]}" and token.count({")": "(", "]": "[", "}": "{"}[last]) < token.count(last):
            token, right = token[:-1], right + 1
        else:
            break
    return token, left, right


def _ascii_host(host: str) -> str | None:
    import idna
    try:
        return idna.encode(host.rstrip("."), uts46=True).decode("ascii").lower()
    except (idna.IDNAError, UnicodeError, ValueError):
        return None


def _valid_host(host: str) -> bool:
    labels = host.split(".")
    return len(labels) >= 2 and all(_LABEL.match(lb) for lb in labels) and not labels[-1].isdigit()


def parse_candidate(token: str) -> tuple[str, str, str] | None:
    """(url, ascii host, host as typed) for one whitespace-free token, or None."""
    m = _SCHEME.match(token)
    explicit = bool(m) or token.lower().startswith("www.")
    rest = token[m.end():] if m else token
    if not rest or rest.startswith("/"):
        return None
    netloc_end = len(rest)
    for sep in "/?#":
        i = rest.find(sep)
        if i != -1:
            netloc_end = min(netloc_end, i)
    netloc, tail = rest[:netloc_end], rest[netloc_end:]
    if "@" in netloc and not m:
        return None                                      # an e-mail address
    host_typed = netloc.rsplit("@", 1)[-1].split(":", 1)[0]
    if not _valid_host(host_typed):
        return None
    ascii_host = _ascii_host(host_typed)
    if ascii_host is None:
        return None
    ext = _psl()(ascii_host)
    if not ext.suffix or not ext.domain:
        return None                                      # vinay.eth, localhost, 1.5eth, v1.2.3
    if not explicit:
        tld = host_typed.rsplit(".", 1)[-1]
        if tld != tld.lower():
            return None                                  # "him.It is" is a sentence, not a site
        if not tail and tld.lower() in FILE_LIKE:
            return None                                  # notes.md, report.zip
    path_query = tail.split("#", 1)[0]
    parts = urlsplit("https://" + netloc.replace(host_typed, ascii_host, 1) + path_query)
    url = urlunsplit(("https", parts.netloc.lower(), parts.path or "/", parts.query, ""))
    return url, ascii_host, host_typed.lower().rstrip(".")


def find_urls(text: str) -> list[FoundUrl]:
    """Every web address in `text`, in order."""
    out: list[FoundUrl] = []
    for m in _TOKEN.finditer(text):
        token, left, right = _strip_edges(m.group(0))
        if "." not in token or token.startswith("<"):
            continue
        # [label](https://x) markdown: take the part inside the parentheses
        md = re.search(r"\]\((https?://[^)]+)\)?$", token)
        if md:
            inner = md.group(1)
            start = m.start() + left + md.start(1)
            token, left = inner, start - m.start()
            right = len(m.group(0)) - left - len(token)
        parsed = parse_candidate(token)
        if parsed is None:
            continue
        url, host, shown = parsed
        start = m.start() + left
        out.append(FoundUrl(start, start + len(token), token, url, host, shown))
    return out


__all__ = ["FoundUrl", "find_urls", "parse_candidate"]
