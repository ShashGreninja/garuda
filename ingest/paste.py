"""Tell typed text from pasted text in the user's prompt, and divert big pastes to a file.

The typed prompt goes to the P-LLM. Pasted content did not come from the user's
own keystrokes (it may be a copied web page, e-mail or spreadsheet), so a paste
of at least ``min_lines`` lines (or ``max_chars`` characters) is converted to a
Markdown/text file meant as Q-LLM input, and the P-LLM prompt gets only a
placeholder with a handle (``$paste1``). Shorter pastes stay inline (and are
still reported as pasted).

How a paste is detected, strongest first:

1. **Bracketed paste** (xterm, GNOME Terminal, iTerm2, kitty, Alacritty, Windows
   Terminal, tmux, VS Code ...): we switch it on with ``ESC[?2004h`` and the
   terminal wraps every paste in ``ESC[200~ ... ESC[201~``.
2. **Burst timing**, for terminals without it: keystrokes arrive one or two
   bytes per read, a paste arrives as one large chunk. A single read holding a
   newline plus more text, or ``BURST_CHARS`` or more characters, is a paste.
3. **Frontends** (web UI, IDE) know about paste events themselves; they can pass
   the markers in the text, or call :func:`route` with segments directly.

Text arriving in the same read right after a paste-end marker is kept in the
paste if it is itself a burst, so a clipboard that embeds ``ESC[201~`` cannot
make the rest of the paste look typed.
"""
from __future__ import annotations

import csv
import hashlib
import os
import re
import sys
from dataclasses import asdict, dataclass, field
from datetime import datetime, timezone
from pathlib import Path

from .addresses import check_addresses
from .bundle import Extraction, Table, md_table

PASTE_START = "\x1b[200~"
PASTE_END = "\x1b[201~"
BURST_CHARS = 24  # an IME can commit a whole word at once; 24+ chars in one read is not typing
DEFAULT_MIN_LINES = 5
DEFAULT_MAX_CHARS = 400


@dataclass
class Segment:
    kind: str  # "typed" | "paste"
    text: str
    how: str = ""  # for pastes: "bracketed-paste" | "burst" | "frontend"


@dataclass
class Paste:
    handle: str  # "$paste1": what the P-LLM sees instead of the content
    lines: int
    chars: int
    sha256: str
    detected_by: str
    diverted: bool  # True: content went to ``file`` (Q-LLM input); False: left inline in the prompt
    file: str | None = None
    detected_format: str = "text"  # "table/tsv" | "table/csv" | "table/markdown" | "table/aligned" | "html" | "text"


@dataclass
class PromptSplit:
    p_llm_prompt: str  # typed text, short pastes inline, long pastes as placeholders
    typed_only: str  # exactly what the user typed (no pasted text at all)
    pastes: list[Paste] = field(default_factory=list)
    normalization: dict = field(default_factory=dict)  # what was stripped from the prompt itself

    @property
    def q_llm_files(self) -> list[str]:
        return [p.file for p in self.pastes if p.file]

    def to_dict(self) -> dict:
        return asdict(self) | {"q_llm_files": self.q_llm_files}


# ---------- parsing ----------

def _norm_newlines(s: str) -> str:
    return s.replace("\r\n", "\n").replace("\r", "\n")


def parse_markers(raw: str) -> list[Segment]:
    """Split text containing bracketed-paste markers into typed / pasted segments."""
    segs: list[Segment] = []
    i = 0
    while i < len(raw):
        s = raw.find(PASTE_START, i)
        if s < 0:
            segs.append(Segment("typed", raw[i:]))
            break
        if s > i:
            segs.append(Segment("typed", raw[i:s]))
        e = raw.find(PASTE_END, s + len(PASTE_START))
        if e < 0:  # unterminated: everything after the start marker is pasted
            segs.append(Segment("paste", raw[s + len(PASTE_START):], "bracketed-paste"))
            break
        segs.append(Segment("paste", raw[s + len(PASTE_START):e], "bracketed-paste"))
        i = e + len(PASTE_END)
    return _merge([Segment(g.kind, _norm_newlines(g.text), g.how) for g in segs if g.text])


def _merge(segs: list[Segment]) -> list[Segment]:
    """Join adjacent segments of the same kind (a long paste can arrive in pieces)."""
    out: list[Segment] = []
    for g in segs:
        if out and out[-1].kind == g.kind and (g.kind == "typed" or out[-1].how == g.how):
            out[-1] = Segment(g.kind, out[-1].text + g.text, g.how)
        else:
            out.append(g)
    return out


# ---------- converting a paste to Markdown ----------

_HTML = re.compile(r"<(html|body|table|div|p|span|tr|td|ul|ol|li|h[1-6]|br|a)\b", re.I)
_MD_TABLE_SEP = re.compile(r"^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)*\|?\s*$")
_ALIGNED = re.compile(r"\s{2,}|\t")


def _rows_if_table(text: str) -> tuple[list[list[str]], str] | None:
    lines = [ln for ln in text.split("\n") if ln.strip()]
    if len(lines) < 2:
        return None
    # Markdown table
    if len(lines) >= 2 and all(ln.strip().startswith("|") for ln in lines) and _MD_TABLE_SEP.match(lines[1]):
        rows = [[c.strip() for c in ln.strip().strip("|").split("|")] for ln in lines if not _MD_TABLE_SEP.match(ln)]
        return rows, "table/markdown"
    # Tab-separated (what spreadsheets and HTML tables put on the clipboard)
    if all("\t" in ln for ln in lines):
        rows = [ln.split("\t") for ln in lines]
        if len({len(r) for r in rows}) <= 2:
            return [[c.strip() for c in r] for r in rows], "table/tsv"
    # CSV / semicolon / pipe separated, with a consistent column count
    try:
        dialect = csv.Sniffer().sniff("\n".join(lines[:20]), delimiters=",;|")
        rows = list(csv.reader(lines, dialect))
        widths = [len(r) for r in rows]
        if min(widths) >= 2 and max(widths) - min(widths) == 0:
            return [[c.strip() for c in r] for r in rows], "table/csv"
    except csv.Error:
        pass
    # Columns aligned with runs of spaces (terminal output, PDF copy)
    split = [[c for c in _ALIGNED.split(ln.strip()) if c] for ln in lines]
    widths = [len(r) for r in split]
    common = max(set(widths), key=widths.count)
    if common >= 2 and widths.count(common) >= 0.8 * len(widths):
        return split, "table/aligned"
    return None


def paste_to_extraction(text: str, handle: str) -> tuple[Extraction, str]:
    """Convert pasted text into an Extraction (tables recognised), plus the detected format."""
    from .html_clean import clean_html

    if _HTML.search(text):
        ex = clean_html(text, source=handle, kind="paste")
        return ex, "html"
    ex = Extraction(kind="paste", source=handle, text=text.strip())
    found = _rows_if_table(text)
    if found:
        rows, fmt = found
        ex.tables.append(Table(f"{handle} table", rows, fmt))
        ex.body_md = md_table(rows)
    else:
        fmt = "text"
        # Keep the user's line breaks: two trailing spaces force a Markdown line break.
        paras = re.split(r"\n\s*\n", ex.text)
        ex.body_md = "\n\n".join("  \n".join(ln.rstrip() for ln in p.split("\n")) for p in paras if p.strip())
    ex.address_checks = check_addresses(text)
    return ex, fmt


# ---------- routing ----------

def route(segments: list[Segment], *, min_lines: int = DEFAULT_MIN_LINES, max_chars: int = DEFAULT_MAX_CHARS,
          out_dir: str | Path = "pastes", fmt: str = "md", write: bool = True) -> PromptSplit:
    """Build the P-LLM prompt and write each large paste to ``out_dir`` as .md / .txt."""
    if fmt not in ("md", "txt"):
        raise ValueError("fmt must be 'md' or 'txt'")
    out_dir = Path(out_dir)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    from .normalize import NormReport, normalize_extraction, normalize_text

    prompt, typed, pastes = [], [], []
    rep = NormReport()
    segments = [Segment(g.kind, normalize_text(g.text, rep), g.how) for g in segments]
    for g in segments:
        if g.kind == "typed":
            prompt.append(g.text)
            typed.append(g.text)
            continue
        text = g.text.strip("\n")
        if not text.strip():
            continue
        n = len(pastes) + 1
        handle = f"$paste{n}"
        lines = text.count("\n") + 1
        digest = hashlib.sha256(text.encode()).hexdigest()
        p = Paste(handle, lines, len(text), digest, g.how or "frontend", diverted=False)
        if lines >= min_lines or len(text) > max_chars:
            ex, p.detected_format = paste_to_extraction(text, handle)
            normalize_extraction(ex)
            ex.title = f"Pasted content {handle}"
            p.diverted = True
            if write:
                out_dir.mkdir(parents=True, exist_ok=True)
                path = out_dir / f"paste_{stamp}_{n}.{fmt}"
                path.write_text(ex.to_markdown(), encoding="utf-8")
                p.file = str(path)
            kind = "table" if p.detected_format.startswith("table") else "text"
            prompt.append(f" [{handle}: pasted {kind}, {lines} lines] ")
        else:
            prompt.append(text)
        pastes.append(p)
    joined = re.sub(r"[ \t]{2,}", " ", "".join(prompt)).strip()
    return PromptSplit(joined, "".join(typed).strip(), pastes, rep.to_dict() if rep else {})


def split_prompt(raw: str, **kw) -> PromptSplit:
    """Raw prompt text (bracketed-paste markers included, if any) -> PromptSplit."""
    return route(parse_markers(raw), **kw)


# ---------- interactive terminal reader ----------

def _bursty(chunk: str) -> bool:
    body = chunk.rstrip("\r\n")
    return "\n" in body or "\r" in body or len(body) >= BURST_CHARS


def read_prompt(prompt: str = "> ", *, stdin=None, stdout=None) -> list[Segment]:
    """Read one prompt from the terminal, keeping typed and pasted parts apart.

    Enter submits; a line ending in ``\\`` continues on the next line; Backspace
    deletes a character, or a whole paste; Ctrl-U clears; Ctrl-C aborts.
    Not a TTY (piped input): the whole input is read, and only bracketed-paste
    markers inside it (if a frontend added them) mark pastes.
    """
    stdin = stdin or sys.stdin
    stdout = stdout or sys.stdout
    if not stdin.isatty():
        return parse_markers(stdin.read())

    import codecs
    import select
    import termios

    fd = stdin.fileno()
    old = termios.tcgetattr(fd)
    new = termios.tcgetattr(fd)
    new[3] &= ~(termios.ICANON | termios.ECHO)  # keep ISIG: Ctrl-C still interrupts
    new[6][termios.VMIN], new[6][termios.VTIME] = 1, 0
    dec = codecs.getincrementaldecoder("utf-8")(errors="replace")
    segs: list[Segment] = []
    n_paste = 0

    def out(s: str):
        stdout.write(s)
        stdout.flush()

    def add_typed(ch: str):
        if segs and segs[-1].kind == "typed":
            segs[-1].text += ch
        else:
            segs.append(Segment("typed", ch))

    def add_paste(text: str, how: str):
        nonlocal n_paste
        text = _norm_newlines(text)
        if not text:
            return
        n_paste += 1
        segs.append(Segment("paste", text, how))
        lines = text.strip("\n").count("\n") + 1
        out(f"[Pasted text #{n_paste} +{lines} line{'s' * (lines != 1)}]")

    def read_more(timeout: float) -> str:
        r, _, _ = select.select([fd], [], [], timeout)
        return dec.decode(os.read(fd, 65536)) if r else ""

    try:
        termios.tcsetattr(fd, termios.TCSADRAIN, new)
        out("\x1b[?2004h" + prompt)
        pending = ""
        in_paste, paste_buf = False, ""
        while True:
            chunk = dec.decode(os.read(fd, 65536))
            if not chunk:
                break
            data = pending + chunk
            pending = ""
            fresh_read = True
            while data:
                if in_paste:
                    e = data.find(PASTE_END)
                    if e < 0:
                        keep = len(PASTE_END) - 1  # the end marker may be split across reads
                        paste_buf += data[:-keep] if len(data) > keep else ""
                        pending = data[-keep:] if len(data) > keep else data
                        data = ""
                        break
                    paste_buf += data[:e]
                    data = data[e + len(PASTE_END):]
                    in_paste = False
                    if data and _bursty(data):  # more clipboard text in the same read: not typing
                        paste_buf += data
                        data = ""
                    add_paste(paste_buf, "bracketed-paste")
                    paste_buf = ""
                    continue
                s = data.find(PASTE_START)
                if s == 0:
                    in_paste, data = True, data[len(PASTE_START):]
                    continue
                if data.startswith("\x1b") and len(data) < len(PASTE_START) and PASTE_START.startswith(data):
                    pending, data = data, ""  # possibly a split start marker
                    break
                plain = data if s < 0 else data[:s]
                data = "" if s < 0 else data[s:]
                if fresh_read and _bursty(plain):
                    # No bracketed paste: a big chunk in one read. Collect the rest of it.
                    while more := read_more(0.03):
                        plain += more
                    add_paste(plain, "burst")
                    fresh_read = False
                    continue
                fresh_read = False
                done = _typed_keys(plain, segs, add_typed, out)
                if done:
                    out("\n")
                    return _merge([g for g in segs if g.text])
        out("\n")
        return _merge([g for g in segs if g.text])
    finally:
        out("\x1b[?2004l")
        termios.tcsetattr(fd, termios.TCSADRAIN, old)


_CSI = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b[@-_]?")


def _typed_keys(keys: str, segs: list[Segment], add_typed, out) -> bool:
    """Apply typed keys. Returns True when Enter submits the prompt."""
    keys = _CSI.sub("", keys)  # arrow keys etc.: no cursor movement in this minimal editor
    for ch in keys:
        if ch in "\r\n":
            if segs and segs[-1].kind == "typed" and segs[-1].text.endswith("\\"):
                segs[-1].text = segs[-1].text[:-1] + "\n"
                out("\b \b\n")
                continue
            return True
        if ch in "\x7f\b":
            if not segs:
                continue
            last = segs[-1]
            if last.kind == "paste":
                segs.pop()
                out("\r\x1b[K[paste removed] ")
            elif last.text:
                last.text = last.text[:-1]
                out("\b \b")
                if not last.text:
                    segs.pop()
        elif ch == "\x15":  # Ctrl-U
            segs.clear()
            out("\r\x1b[K")
        elif ch == "\x04":  # Ctrl-D
            if not segs:
                raise EOFError
            return True
        elif ch.isprintable() or ch == "\t":
            add_typed(ch)
            out(ch)
    return False
