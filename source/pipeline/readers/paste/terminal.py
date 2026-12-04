"""Read one prompt from the terminal, telling typed text from pasted text.

Copied from branch f0101_web_extract_and_detect_cpy_paste (ingest/paste.py: the bracketed-
paste reader, the burst-timing fallback, the marker parser). Changed here: routing (what
becomes $pasteN, what stays inline) moved to orchestrator/intake.py, and nothing is written
to disk (the source branch wrote pastes to a pastes/ folder).

How a paste is detected, strongest first:

1. **Bracketed paste** (xterm, GNOME Terminal, iTerm2, kitty, Alacritty, Windows Terminal,
   tmux, VS Code ...): switched on with ``ESC[?2004h``; the terminal wraps every paste in
   ``ESC[200~ ... ESC[201~``.
2. **Burst timing**, for terminals without it: keystrokes arrive one or two bytes per read,
   a paste arrives as one large chunk. A single read holding a newline plus more text, or
   ``BURST_CHARS`` or more characters, is a paste.
3. **Frontends** (web UI, extension) know about paste events themselves; they pass the
   markers in the text (``parse_markers``) or build the segments directly.

Text arriving in the same read right after a paste-end marker is kept in the paste if it is
itself a burst, so a clipboard that embeds ``ESC[201~`` cannot make the rest look typed.
Enter submits; a line ending in ``\\`` continues; Backspace deletes a character, or a whole
paste; Ctrl-U clears; Ctrl-C aborts. Piped (non-TTY) input: only markers mark pastes.
"""
from __future__ import annotations

import os
import re
import sys
from dataclasses import dataclass

PASTE_START = "\x1b[200~"
PASTE_END = "\x1b[201~"
BURST_CHARS = 24  # an IME can commit a whole word at once; 24+ chars in one read is not typing


@dataclass
class Segment:
    kind: str       # "typed" | "paste"
    text: str
    how: str = ""   # for pastes: "bracketed-paste" | "burst" | "frontend"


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


__all__ = ["PASTE_END", "PASTE_START", "Segment", "parse_markers", "read_prompt"]
