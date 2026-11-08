"""Unicode normalisation: models and regexes should see what a human sees.

Adapted from the ingest stage on branch f0101_web_extract_and_detect_cpy_paste
(ingest/normalize.py), reduced to the parts the payment path needs:

1. NFKC, so full-width "０ｘ１２" becomes "0x12" and cannot dodge the address regex.
   A superscript after a digit is written as "^n" first so "10³" does not become "103".
2. Strip every Cf character (zero-width space/joiners, bidi overrides, soft hyphen,
   the U+E0000 tag block that can smuggle invisible ASCII), variation selectors and
   control characters (except tab/newline).
3. Flag (never rewrite) words that mix Latin with a confusable script ("Vіnay" with a
   Cyrillic "і"), because contact names are matched exactly.
"""
from __future__ import annotations

import re
import unicodedata
from dataclasses import dataclass, field

_SUPERSCRIPTS = str.maketrans("⁰¹²³⁴⁵⁶⁷⁸⁹", "0123456789")
_SUPER_AFTER_DIGIT = re.compile(r"(?<=\d)([⁰¹²³⁴⁵⁶⁷⁸⁹]+)")
_VARIATION = re.compile("[︀-️\U000e0100-\U000e01ef]")


@dataclass
class NormReport:
    removed: dict[str, int] = field(default_factory=dict)
    nfkc_changed: int = 0
    mixed_script_words: list[str] = field(default_factory=list)

    def add(self, kind: str, n: int = 1) -> None:
        self.removed[kind] = self.removed.get(kind, 0) + n

    @property
    def suspicious(self) -> bool:
        return bool(self.removed.get("tag characters") or self.removed.get("bidi controls")
                    or self.mixed_script_words)


def _script(ch: str) -> str:
    if ch.isascii():
        return "latin" if ch.isalpha() else ""
    try:
        name = unicodedata.name(ch)
    except ValueError:
        return "unknown"
    for script in ("LATIN", "CYRILLIC", "GREEK", "ARMENIAN", "CHEROKEE"):
        if name.startswith(script):
            return script.lower()
    return "other" if ch.isalpha() else ""


def normalize_text(text: str, report: NormReport | None = None) -> str:
    rep = report if report is not None else NormReport()
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    text = _SUPER_AFTER_DIGIT.sub(lambda m: "^" + m.group(1).translate(_SUPERSCRIPTS), text)
    nfkc = unicodedata.normalize("NFKC", text)
    if nfkc != text:
        rep.nfkc_changed += 1
    out = []
    for ch in nfkc:
        cat = unicodedata.category(ch)
        cp = ord(ch)
        if 0xE0000 <= cp <= 0xE007F:
            rep.add("tag characters")
            continue
        if ch in "‪‫‬‭‮⁦⁧⁨⁩‎‏":
            rep.add("bidi controls")
            continue
        if cat == "Cf":
            rep.add("invisible format characters")
            continue
        if cat in ("Cc", "Cs", "Co", "Cn") and ch not in "\n\t":
            rep.add("control/private characters")
            continue
        out.append(ch)
    text = _VARIATION.sub("", "".join(out))
    for word in re.findall(r"\w+", text):
        scripts = {_script(c) for c in word} - {""}
        if "latin" in scripts and len(scripts) > 1:
            rep.mixed_script_words.append(word)
    return text


# Common Cyrillic/Greek look-alikes -> Latin. Used only to *compare* names (never to rewrite data),
# so "Vіnay" (Cyrillic і) is recognised as an attempt to look like the saved contact "vinay".
_CONFUSABLE = str.maketrans({
    "а": "a", "е": "e", "о": "o", "р": "p", "с": "c", "у": "y", "х": "x", "і": "i", "ј": "j", "ѕ": "s",
    "ԁ": "d", "һ": "h", "ӏ": "l", "ԛ": "q", "ԝ": "w", "в": "b", "н": "h", "к": "k", "м": "m", "т": "t",
    "А": "a", "В": "b", "Е": "e", "К": "k", "М": "m", "Н": "h", "О": "o", "Р": "p", "С": "c", "Т": "t",
    "Х": "x", "І": "i", "α": "a", "ο": "o", "ρ": "p", "ν": "v", "ι": "i", "κ": "k", "τ": "t", "υ": "u",
    "Α": "a", "Β": "b", "Ε": "e", "Ι": "i", "Κ": "k", "Μ": "m", "Ν": "n", "Ο": "o", "Ρ": "p", "Τ": "t",
    "Χ": "x", "Υ": "y", "Ζ": "z",
})


def skeleton(s: str) -> str:
    return unicodedata.normalize("NFKC", s).translate(_CONFUSABLE).lower()


def mixed_script(s: str) -> bool:
    for word in re.findall(r"\w+", s):
        scripts = {_script(c) for c in word} - {""}
        if "latin" in scripts and len(scripts) > 1:
            return True
    return False
