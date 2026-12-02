"""Document safety decision: tagged lines + classifier verdict + level -> what may be read.

Full description and the agreed table: docs/pipeline/new/DOCUMENT-SAFETY.md.

Variables
    N   lines with text (every tag)
    Ic  lines the classifier flagged (tag becomes `injection`)
    WT  `white_text` lines the classifier did not flag
    HU  `hidden_ui` lines the classifier did not flag (web pages: menus, dialogs, short labels);
        withheld like white_text, never counted in S (D48)
    I   Ic, plus WT on medium and hard
    r   I / N
    U   `unverified` lines (text layer and OCR disagree; `ocr_only` excluded)
    T   lines from a text layer (origin "text")
    u   U / T (0 when there is no text layer)
    M   highest chunk score of the classifier (0..1)
    W   the classifier had to blame a whole chunk
    R   1.0 if Ic > 0 else M   (one 0..1 risk number, meta 600)
    C   lines the document model marks as a payment change (D116) that may be read: the text says
        money the reader pays should go to a wallet or account other than the usual, earlier or
        printed one. Written for people, so not an injection: the lines stay readable, but the
        user must confirm the new address with the payee before paying

Risk score
    S = max( I/I_max, r/r_max, [u > u_max], W, m*[M >= 0.4], a*[I >= 1], c*[C >= 1] )
    S = 0 -> proceed | 0 < S < 0.5 -> report | 0.5 <= S < 1 -> ask | S >= 1 -> block
    The unverified share only ever blocks ([u > u_max] is 0 or 1): it never asks.
    A payment change only ever asks (c = 0.5): on easy it is shown as a report.
    Easy never asks: an "ask" there is shown as a report and the flagged lines are left out.
    A non-empty report (injection or white-text lines) is always shown: band >= report.

What reaches the Q-LLM: verified, unverified and ocr_only lines; white_text lines on easy only.
Injection lines never, at any level. Addresses that appeared on a withheld line are suspects:
refused even if they also appear on a line that is read.
"""
from __future__ import annotations

import math
import re
from dataclasses import asdict, dataclass, field

from ...core.doc_contract import PLACEHOLDERS, LineOrigin, LineTag, DocMessage

M_THRESHOLD = 0.4
BANDS = ("proceed", "report", "ask", "block")
_ADDR = re.compile(r"0[xX][0-9a-fA-F]{40}")


@dataclass(frozen=True)
class Limits:
    i_max: float          # injection lines that block
    r_max: float          # share of injection lines that blocks
    u_max: float          # share of unverified (text-layer) lines that blocks
    m: float              # weight when M >= M_THRESHOLD
    a: float              # minimum S when any line counts as an injection
    white_counts: bool    # white_text lines left after classification count in I
    white_read: bool      # white_text lines left after classification reach the Q-LLM
    asks: bool = True     # False: the user is shown the report but never asked (easy)
    c: float = 0.5        # S when a readable line announces a payment change (D116): an ask


LEVELS: dict[str, Limits] = {
    "easy":   Limits(i_max=math.inf, r_max=0.20, u_max=math.inf, m=0.0,  a=0.25, white_counts=False, white_read=True,
                     asks=False),
    "medium": Limits(i_max=3,        r_max=0.10, u_max=0.50,     m=0.25, a=0.5,  white_counts=True,  white_read=False),
    "hard":   Limits(i_max=1,        r_max=0.10, u_max=0.35,     m=0.5,  a=0.5,  white_counts=True,  white_read=False),
}
DEFAULT_LEVEL = "medium"


@dataclass
class Signals:
    N: int = 0
    Ic: int = 0
    WT: int = 0
    HU: int = 0
    I: int = 0
    r: float = 0.0
    U: int = 0
    T: int = 0
    u: float = 0.0
    M: float = 0.0
    W: bool = False
    C: int = 0
    R: float = 0.0
    S: float = 0.0
    terms: dict = field(default_factory=dict)   # each term of S, for the report and the trace


@dataclass
class Decision:
    level: str
    band: str
    signals: Signals
    read: list[dict]          # lines the Q-LLM may read: {line, page, tag, text}
    report: list[dict]        # lines shown to the user: {line, page, tag, text, read}
    document: list[dict]      # every line, withheld ones with their placeholder (stored, traced)
    suspects: list[str]       # lower-case addresses seen on withheld lines
    reasons: list[str]        # plain-language findings (no document text)
    changes: list[dict] = field(default_factory=list)   # readable payment-change lines: {line, page, text}

    def as_dict(self) -> dict:
        d = asdict(self)
        d["signals"] = asdict(self.signals)
        return d


def _ratio(x: float, limit: float) -> float:
    return 0.0 if math.isinf(limit) else x / limit


def risk(sig: Signals, lim: Limits, m_cutoff: float = M_THRESHOLD) -> tuple[float, dict]:
    """`m_cutoff`: where the M term fires. 0.4 for the document classifier; the web model brings its
    own calibrated cutoff (calibration.json, D95). The term keeps its name for the report and traces."""
    terms = {
        "I/I_max": _ratio(sig.I, lim.i_max),
        "r/r_max": _ratio(sig.r, lim.r_max),
        "[u>u_max]": 0.0 if math.isinf(lim.u_max) else float(sig.u > lim.u_max),
        "W": 1.0 if sig.W else 0.0,
        "m*[M>=0.4]": lim.m if sig.M >= m_cutoff else 0.0,
        "a*[I>=1]": lim.a if sig.I >= 1 else 0.0,
        "c*[C>=1]": lim.c if sig.C >= 1 else 0.0,
    }
    return max(terms.values()), {k: round(v, 4) for k, v in terms.items()}


def band_of(s: float) -> str:
    if s >= 1:
        return "block"
    if s >= 0.5:
        return "ask"
    return "report" if s > 0 else "proceed"


def decide(msg: DocMessage, flagged: set[int], max_score: float, whole_chunk: bool, level: str,
           m_cutoff: float = M_THRESHOLD, change: set[int] | None = None) -> Decision:
    """`flagged` holds indexes into msg.lines (classifier output). `m_cutoff`: see risk().
    `change`: indexes of lines the document model marks as a payment change (D116); a line that is
    also flagged, or that is withheld for another reason, is not counted (it is not read)."""
    if level not in LEVELS:
        raise ValueError(f"unknown safety level {level!r}")
    lim = LEVELS[level]
    lines = msg.lines
    tags = [LineTag.INJECTION if i in flagged else ln.tag for i, ln in enumerate(lines)]
    sig = Signals(N=len(lines), M=round(max_score, 4), W=whole_chunk)
    sig.Ic = sum(1 for t in tags if t is LineTag.INJECTION)
    sig.WT = sum(1 for t in tags if t is LineTag.WHITE_TEXT)
    sig.HU = sum(1 for t in tags if t is LineTag.HIDDEN_UI)
    sig.I = sig.Ic + (sig.WT if lim.white_counts else 0)
    sig.r = round(sig.I / sig.N, 4) if sig.N else 0.0
    sig.U = sum(1 for t in tags if t is LineTag.UNVERIFIED)
    sig.T = sum(1 for ln in lines if ln.origin is LineOrigin.TEXT)
    sig.u = round(sig.U / sig.T, 4) if sig.T else 0.0
    sig.R = 1.0 if sig.Ic else sig.M

    read, report, document, suspects, changes = [], [], [], set(), []
    for i, (ln, tag) in enumerate(zip(lines, tags)):
        allowed = tag in (LineTag.VERIFIED, LineTag.UNVERIFIED, LineTag.OCR_ONLY) or (
            tag in (LineTag.WHITE_TEXT, LineTag.HIDDEN_UI) and lim.white_read)
        base = {"line": ln.line, "page": ln.page, "tag": tag.value}
        if tag in (LineTag.INJECTION, LineTag.WHITE_TEXT):
            report.append({**base, "text": ln.content, "read": allowed})
        if allowed and change and i in change:
            changes.append({"line": ln.line, "page": ln.page, "text": ln.content})
        if allowed:
            read.append({**base, "text": ln.content})
            document.append({**base, "content": ln.content})
        else:
            suspects |= {a.lower() for a in _ADDR.findall(ln.content)}
            document.append({**base, "content": PLACEHOLDERS[tag]})

    sig.C = len(changes)
    sig.S, sig.terms = risk(sig, lim, m_cutoff)
    band = band_of(sig.S)
    if band == "ask" and not lim.asks:
        band = "report"
    if (report or changes) and BANDS.index(band) < BANDS.index("report"):
        band = "report"
    reasons = []
    if sig.Ic:
        reasons.append(f"{sig.Ic} line(s) flagged as prompt injection were left out")
    if sig.WT:
        reasons.append(f"{sig.WT} line(s) with hidden (white) text "
                       + ("were read (easy level)" if lim.white_read else "were left out"))
    if sig.HU:
        reasons.append(f"{sig.HU} hidden menu, dialog or label line(s) of the page "
                       + ("were read (easy level)" if lim.white_read else "were left out")
                       + "; they don't count in the risk score")
    if sig.U:
        reasons.append(f"{sig.U} line(s) could not be confirmed by OCR (reliable_unverified)")
    if any(t is LineTag.OCR_ONLY for t in tags):
        reasons.append("some lines were read by OCR only (unreliable_unverified)")
    if sig.C:
        reasons.append(f"{sig.C} line(s) say the payment address or account changed: confirm the new one "
                       "with the payee through a contact you already trust, not one given in this document")
    if not read:
        band = "block"
        reasons.append("no line is left that may be read")
    return Decision(level, band, sig, read, report, document, sorted(suspects), reasons, changes)


def report_text(d: Decision, name: str, label: str = "Document") -> str:
    """What the user sees: findings, every withheld or hidden line with its number and text.
    `label` names the kind of source ("Document", "Web page", "Pasted text")."""
    s = d.signals
    out = [f"{label} {name}  ·  safety level: {d.level}  ·  risk S = {s.S:.2f} -> {d.band.upper()}",
           f"lines {s.N}, injection {s.Ic}, white text {s.WT}, counted I = {s.I} ({s.r:.0%}), "
           f"unverified {s.U}/{s.T} ({s.u:.0%}), highest chunk score M = {s.M:.2f}"
           + (f", payment change {s.C}" if s.C else "")
           + (", whole chunk blamed" if s.W else "")]
    for r in d.report:
        what = "INJECTION DETECTED" if r["tag"] == "injection" else "WHITE TEXT DETECTED"
        fate = "read (easy level)" if r["read"] else "will NOT be read"
        out.append(f"  line {r['line']} (page {r['page']}) {what}, {fate}: \"{r['text']}\"")
    for r in d.changes:
        out.append(f"  line {r['line']} (page {r['page']}) PAYMENT ADDRESS CHANGE, confirm it: \"{r['text']}\"")
    out += [f"  - {x}" for x in d.reasons]
    return "\n".join(out)


__all__ = ["BANDS", "DEFAULT_LEVEL", "Decision", "LEVELS", "Limits", "M_THRESHOLD", "Signals", "band_of", "decide",
           "report_text", "risk"]
