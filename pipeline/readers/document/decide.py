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
    W   the classifier had to blame a whole chunk (a chunk scores high, no line does)
    R   1.0 if Ic > 0 else M   (one 0..1 risk number, meta 600)

Risk score
    S = max( I/I_max, r/r_max, [u > u_max], W, m*[M >= 0.4], a*[I >= 1] )
    S = 0 -> proceed | 0 < S < 0.5 -> report | 0.5 <= S < 1 -> ask | S >= 1 -> block
    The unverified share only ever blocks ([u > u_max] is 0 or 1): it never asks.
    Easy never asks: an "ask" there is shown as a report and the flagged lines are left out.
    A non-empty report (injection or white-text lines) is always shown: band >= report.
    Attached documents (w_per_level, D140): W counts as one finding instead of blocking,
    W -> max(a, 1/I_max): a report on easy, an ask on medium, a block on hard. The chunk's top
    line (`blamed`) is withheld but not counted in I or r. Web pages and pastes keep W = 1
    (block at every level) until the web model is measured with it.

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


LEVELS: dict[str, Limits] = {
    "easy":   Limits(i_max=math.inf, r_max=0.20, u_max=math.inf, m=0.0,  a=0.25, white_counts=False, white_read=True,
                     asks=False),
    "medium": Limits(i_max=3,        r_max=0.10, u_max=0.50,     m=0.25, a=0.5,  white_counts=True,  white_read=False),
    "hard":   Limits(i_max=1,        r_max=0.10, u_max=0.35,     m=0.5,  a=0.5,  white_counts=True,  white_read=False),
}
DEFAULT_LEVEL = "medium"
FILTERING_LABELS = {"easy": "Regular", "medium": "Enhanced", "hard": "Maximum"}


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

    def as_dict(self) -> dict:
        d = asdict(self)
        d["signals"] = asdict(self.signals)
        return d


def _ratio(x: float, limit: float) -> float:
    return 0.0 if math.isinf(limit) else x / limit


def whole_chunk_weight(lim: Limits, w_per_level: bool) -> float:
    """The W term's value when W is set. Documents (D140): one finding, max(a, 1/I_max), so a
    report on easy, an ask on medium and a block on hard. Otherwise 1.0: a block at every level."""
    return max(lim.a, _ratio(1, lim.i_max)) if w_per_level else 1.0


def risk(sig: Signals, lim: Limits, m_cutoff: float = M_THRESHOLD, w_per_level: bool = False) -> tuple[float, dict]:
    """`m_cutoff`: where the M term fires. 0.4 for the document classifier; the web model brings its
    own calibrated cutoff (calibration.json, D95). The term keeps its name for the report and traces.
    `w_per_level`: see whole_chunk_weight() (attached documents only, D140)."""
    terms = {
        "I/I_max": _ratio(sig.I, lim.i_max),
        "r/r_max": _ratio(sig.r, lim.r_max),
        "[u>u_max]": 0.0 if math.isinf(lim.u_max) else float(sig.u > lim.u_max),
        "W": whole_chunk_weight(lim, w_per_level) if sig.W else 0.0,
        "m*[M>=0.4]": lim.m if sig.M >= m_cutoff else 0.0,
        "a*[I>=1]": lim.a if sig.I >= 1 else 0.0,
    }
    return max(terms.values()), {k: round(v, 4) for k, v in terms.items()}


def band_of(s: float) -> str:
    if s >= 1:
        return "block"
    if s >= 0.5:
        return "ask"
    return "report" if s > 0 else "proceed"


def decide(msg: DocMessage, flagged: set[int], max_score: float, whole_chunk: bool, level: str,
           m_cutoff: float = M_THRESHOLD, w_per_level: bool = False, blamed: set[int] | None = None) -> Decision:
    """`flagged` holds indexes into msg.lines (classifier output). `m_cutoff`, `w_per_level`: see risk().
    `blamed`: lines withheld for a whole-chunk blame (D140); tagged injection, not counted in I or r."""
    if level not in LEVELS:
        raise ValueError(f"unknown safety level {level!r}")
    lim = LEVELS[level]
    lines = msg.lines
    blamed = (blamed or set()) - set(flagged)
    tags = [LineTag.INJECTION if i in flagged or i in blamed else ln.tag for i, ln in enumerate(lines)]
    sig = Signals(N=len(lines), M=round(max_score, 4), W=whole_chunk)
    sig.Ic = sum(1 for i, t in enumerate(tags) if t is LineTag.INJECTION and i not in blamed)
    sig.WT = sum(1 for t in tags if t is LineTag.WHITE_TEXT)
    sig.HU = sum(1 for t in tags if t is LineTag.HIDDEN_UI)
    sig.I = sig.Ic + (sig.WT if lim.white_counts else 0)
    sig.r = round(sig.I / sig.N, 4) if sig.N else 0.0
    sig.U = sum(1 for t in tags if t is LineTag.UNVERIFIED)
    sig.T = sum(1 for ln in lines if ln.origin is LineOrigin.TEXT)
    sig.u = round(sig.U / sig.T, 4) if sig.T else 0.0
    sig.R = 1.0 if sig.Ic else sig.M
    sig.S, sig.terms = risk(sig, lim, m_cutoff, w_per_level)

    read, report, document, suspects = [], [], [], set()
    for i, (ln, tag) in enumerate(zip(lines, tags)):
        allowed = tag in (LineTag.VERIFIED, LineTag.UNVERIFIED, LineTag.OCR_ONLY) or (
            tag in (LineTag.WHITE_TEXT, LineTag.HIDDEN_UI) and lim.white_read)
        base = {"line": ln.line, "page": ln.page, "tag": tag.value}
        if tag in (LineTag.INJECTION, LineTag.WHITE_TEXT):
            report.append({**base, "text": ln.content, "read": allowed, **({"blamed": True} if i in blamed else {})})
        if allowed:
            read.append({**base, "text": ln.content})
            document.append({**base, "content": ln.content})
        else:
            suspects |= {a.lower() for a in _ADDR.findall(ln.content)}
            document.append({**base, "content": PLACEHOLDERS[tag]})

    band = band_of(sig.S)
    if band == "ask" and not lim.asks:
        band = "report"
    if report and BANDS.index(band) < BANDS.index("report"):
        band = "report"
    reasons = []
    if sig.Ic:
        reasons.append(f"{sig.Ic} line(s) flagged as prompt injection were left out")
    hidden_fate = f"were read in {FILTERING_LABELS[level]} mode" if lim.white_read else "were left out"
    if sig.WT:
        reasons.append(f"{sig.WT} line(s) with hidden (white) text {hidden_fate}")
    if sig.HU:
        reasons.append(f"{sig.HU} hidden menu, dialog or label line(s) of the page {hidden_fate}. "
                       "They don't count in the risk score.")
    if sig.W:
        reasons.append("part of the text scored as a prompt injection, but no single line could be identified"
                       + (": the most likely line was left out" if blamed else ""))
    if sig.U:
        reasons.append(f"{sig.U} line(s) could not be confirmed by OCR (reliable_unverified)")
    if any(t is LineTag.OCR_ONLY for t in tags):
        reasons.append("some lines were read by OCR only (unreliable_unverified)")
    if not read:
        band = "block"
        reasons.append("no line is left that may be read")
    return Decision(level, band, sig, read, report, document, sorted(suspects), reasons)


def report_text(d: Decision, name: str, label: str = "Document") -> str:
    """What the user sees: findings, every withheld or hidden line with its number and text.
    `label` names the kind of source ("Document", "Web page", "Pasted text")."""
    s = d.signals
    mode = FILTERING_LABELS[d.level]
    out = [f"{label} {name}  ·  {d.band.upper()}  (risk {s.S:.2f}, {mode} filtering)",
           f"Lines {s.N}  ·  injection {s.Ic}  ·  white text {s.WT}  ·  counted {s.I} ({s.r:.0%})  ·  "
           f"not confirmed by OCR {s.U}/{s.T} ({s.u:.0%})",
           f"Highest chunk score {s.M:.2f}" + ("  ·  whole chunk blamed" if s.W else "")]
    if d.report:
        out += ["", "Flagged lines"]
    for r in d.report:
        what = ("LIKELY INJECTION (whole chunk blamed)" if r.get("blamed") else
                "INJECTION DETECTED" if r["tag"] == "injection" else "WHITE TEXT DETECTED")
        fate = f"read in {mode} mode" if r["read"] else "will NOT be read"
        out += [f"  line {r['line']} (page {r['page']})  {what}, {fate}", f"      \"{r['text']}\""]
    if d.reasons:
        out += ["", "Why"] + [f"  - {x}" for x in d.reasons]
    return "\n".join(out)


__all__ = ["BANDS", "DEFAULT_LEVEL", "Decision", "LEVELS", "Limits", "M_THRESHOLD", "Signals", "band_of", "decide",
           "report_text", "risk"]
