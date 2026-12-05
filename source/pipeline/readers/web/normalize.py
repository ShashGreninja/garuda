"""Text normalisation for web pages: the models should only see clean text a person also sees.

Copied from branch f0101_web_extract_and_detect_cpy_paste (ingest/normalize.py). Changed here:
  - `normalize_extraction` is gone (this pipeline normalises each line, readers/web/page.py);
  - `fold_homoglyphs` added: the copy of a line the injection classifier reads has
    look-alike letters in flagged words replaced by the Latin letter they imitate
    ("ignоre" with a Cyrillic о is scored as "ignore"). The Q-LLM still reads the
    original line, and the flagged words are listed in the safety report. Web only, and
    not part of the risk score (reference/pipeline/ISSUES.md has the follow-up for both).

Applied to every string of an Extraction (text, Markdown, table cells, OCR text,
alt/title, metadata) and to pasted text.

1. **NFKC**: look-alike *forms* become plain ones. Full-width ``０ｘ…`` -> ``0x…``,
   ligatures (``ﬁ`` -> ``fi``), circled digits, ... A superscript right after a
   digit is first written as an exponent (``10³`` -> ``10^3``), since NFKC alone
   would turn it into ``103`` and change an amount.
2. **Invisible characters**: everything in category **Cf** (zero-width space/joiners,
   bidi controls, soft hyphen, the tag block U+E0000–E007F that can smuggle
   instructions), plus **variation selectors** (U+FE00–FE0F, U+E0100–E01EF; they
   are category Mn, so they need their own rule).
   Exception: ZWJ/ZWNJ *between two Devanagari letters* are kept: in Hindi they
   choose between a conjunct and a half form, and cannot carry hidden text there.
3. **Emoji and pictographs**: emoji, dingbats, misc. symbols, regional-indicator
   flags, skin-tone modifiers, keycap marks, and private-use code points (icon
   fonts). Plain punctuation, currency and maths symbols (× ÷ € ₹ ±) are kept.
4. **Controls / unassigned / surrogates** (Cc except tab and newline, Cn, Cs).

Combining marks (Mn) are otherwise **kept**: Devanagari matras and viramas
are Mn, and stripping them would corrupt Hindi.

Homoglyphs (Cyrillic "а" posing as Latin "a") are *not* changed by NFKC. Words
that mix scripts in a confusable way are **flagged** (confusable_homoglyphs),
never rewritten. Wallet addresses are protected separately by the strict ASCII
hex regex + EIP-55 checksum (addresses.py).
"""
from __future__ import annotations

import re
import unicodedata
from collections import Counter
from dataclasses import dataclass, field

try:
    from confusable_homoglyphs import confusables
except ImportError:  # optional: then homoglyphs are simply not flagged
    confusables = None

VARIATION_SELECTORS = re.compile("[︀-️\U000e0100-\U000e01ef]")
DEVANAGARI = re.compile("[ऀ-ॿ꣠-ꣿ]")
ZWJ_ZWNJ = {"‌", "‍"}
# Emoji / pictograph blocks (Unicode 15): misc symbols & pictographs, emoticons,
# transport, supplemental symbols, symbols & pictographs ext-A, chess, mahjong,
# domino, playing cards, enclosed alphanumeric/ideographic supplements (🅰 🈚),
# misc symbols (☀ ★), dingbats (✂ ❮), misc technical emoji (⌚ ⏰), arrows/stars (⭐ ⬆).
EMOJI = re.compile(
    "[\U0001f000-\U0001faff\U0001fc00-\U0001fffd"
    "☀-➿⬀-⯿⌚⌛⌨⏏⏩-⏳⏸-⏺"
    "Ⓜ〰〽㊗㊙⤴⤵⃣⭐⭕]"
)
_KEEP_CC = {"\n", "\t"}
# A run of removed characters (with any spaces between them) and the spaces around it.
_GAP = re.compile("( ?)\0(?:[ \0]*\0)?( ?)(?=([.,;:!?)\n]|$)?)")
SUPERSCRIPT_MAP = str.maketrans("⁰¹²³⁴⁵⁶⁷⁸⁹⁻⁺", "0123456789-+")
SUPERSCRIPT_RUN = re.compile("(?<=[0-9])[⁰¹²³⁴⁵⁶⁷⁸⁹⁻⁺]+")
_WORD = re.compile(r"\w+(?:[.'\-]\w+)*", re.UNICODE)


@dataclass
class NormReport:
    removed: Counter = field(default_factory=Counter)  # category -> count
    changed_by_nfkc: int = 0  # strings NFKC changed
    homoglyphs: list[dict] = field(default_factory=list)  # flagged words

    def merge(self, other: "NormReport") -> None:
        self.removed.update(other.removed)
        self.changed_by_nfkc += other.changed_by_nfkc
        seen = {h["word"] for h in self.homoglyphs}
        self.homoglyphs += [h for h in other.homoglyphs if h["word"] not in seen]

    def to_dict(self) -> dict:
        return {"removed": dict(self.removed), "changed_by_nfkc": self.changed_by_nfkc,
                "homoglyphs": self.homoglyphs}

    def __bool__(self) -> bool:
        return bool(self.removed or self.changed_by_nfkc or self.homoglyphs)


def _classify(ch: str, prev: str, nxt: str) -> str | None:
    """The removal category of ``ch``, or None to keep it."""
    cp = ord(ch)
    if ch in _KEEP_CC:
        return None
    if VARIATION_SELECTORS.match(ch):
        return "variation selector"
    if 0xE0000 <= cp <= 0xE007F:
        return "tag character"
    cat = unicodedata.category(ch)
    if cat == "Cf":
        if ch in ZWJ_ZWNJ and DEVANAGARI.match(prev or " ") and DEVANAGARI.match(nxt or " "):
            return None
        if ch == "‍":
            return "emoji"  # a ZWJ elsewhere glues emoji sequences
        return "invisible format character"
    if EMOJI.match(ch) or cat == "Sk" and 0x1F3FB <= cp <= 0x1F3FF:
        return "emoji"
    if cat == "Co":
        return "private-use (icon font)"
    if cat in ("Cc", "Cn", "Cs"):
        return "control/unassigned"
    return None


def normalize_text(s: str, report: NormReport | None = None, *, flag_homoglyphs: bool = True) -> str:
    """NFKC + strip invisible/emoji/irregular characters. Updates ``report`` in place."""
    if not s:
        return s
    rep = report if report is not None else NormReport()
    # NFKC would turn "10³" into "103": keep exponents explicit first ("10^3").
    pre = SUPERSCRIPT_RUN.sub(lambda m: "^" + m.group(0).translate(SUPERSCRIPT_MAP), s)
    out = unicodedata.normalize("NFKC", pre)
    if out != s:
        rep.changed_by_nfkc += 1
    kept = []
    for i, ch in enumerate(out):
        why = _classify(ch, out[i - 1] if i else "", out[i + 1] if i + 1 < len(out) else "")
        if why:
            rep.removed[why] += 1
            kept.append("\0")  # placeholder: tidy the spacing around removals only
        else:
            kept.append(ch)
    out = "".join(kept)
    if "\0" in out:
        # "a 🚀 b" -> "a b", "a🚀b" -> "ab", "now 👍." -> "now." ; other spacing (table padding) untouched
        out = _GAP.sub(lambda m: " " if (m.group(1) or m.group(2)) and m.group(3) is None else "", out)
        out = out.replace("\0", "")
    if flag_homoglyphs:
        rep.homoglyphs += [h for h in find_homoglyphs(out) if h["word"] not in {x["word"] for x in rep.homoglyphs}]
    return out


def find_homoglyphs(text: str) -> list[dict]:
    """Words mixing scripts with characters that look like another script's letters."""
    if confusables is None or text.isascii():
        return []
    found, seen = [], set()
    for w in _WORD.findall(text):
        if w in seen or w.isascii() or len(w) < 2:
            continue
        seen.add(w)
        if not confusables.is_mixed_script(w):
            continue  # pure Hindi or pure Latin words are fine
        hits = confusables.is_dangerous(w) and confusables.is_confusable(w, preferred_aliases=["latin"])
        if hits:
            found.append({"word": w, "lookalikes": [
                {"char": h["character"], "codepoint": f"U+{ord(h['character']):04X}", "alias": h["alias"]}
                for h in hits]})
    return found


def fold_homoglyphs(text: str) -> str:
    """`text` with each flagged mixed-script word's look-alike letters made Latin (classifier input only)."""
    if confusables is None or text.isascii():
        return text

    def fold(m: re.Match) -> str:
        w = m.group(0)
        if w.isascii() or len(w) < 2 or not confusables.is_mixed_script(w) or not confusables.is_dangerous(w):
            return w
        hits = confusables.is_confusable(w, preferred_aliases=["latin"], greedy=True) or []
        table = {}
        for h in hits:
            latin = next((g["c"] for g in h.get("homoglyphs", []) if g["c"].isascii()), None)
            if latin:
                table[h["character"]] = latin
        return "".join(table.get(ch, ch) for ch in w)

    return _WORD.sub(fold, text)


__all__ = ["NormReport", "find_homoglyphs", "fold_homoglyphs", "normalize_text"]
