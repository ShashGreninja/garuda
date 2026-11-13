"""CLI renderer for progress events: a spinner with a live timer per LLM phase,
a finished line with the phase's time, and the turn's total at the end.

Writes to stderr, so replies on stdout stay clean. On a terminal the current
line is redrawn in place with `\\r` (padded with spaces rather than ANSI codes,
so old Windows consoles work too); anywhere else it prints only finished lines.

The total is wall time for the turn, minus the time the policy engine held the
terminal (that is the user reading the approval screen, not the agent working).
"""
from __future__ import annotations

import random
import sys
import threading
import time
from typing import Callable, TextIO

from .core.progress import Event, Phase, Status

LINES: dict[Phase, tuple[str, ...]] = {
    Phase.UNDERSTANDING: (
        "Understanding your request…",
        "Figuring out what you need…",
        "Reading your message…",
        "Working out what you're asking for…",
    ),
    Phase.PLANNING: (
        "Preparing the details…",
        "Working out the specifics…",
        "Putting the pieces together…",
        "Drafting what needs to happen…",
    ),
    Phase.READING_DOCUMENT: (
        "Reading your document…",
        "Going through the document…",
        "Looking for the details in your document…",
        "Checking the document for what we need…",
    ),
}

UNICODE_FRAMES = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"
ASCII_FRAMES = "|/-\\"
INTERVAL = 0.08


def format_seconds(seconds: float) -> str:
    seconds = max(0.0, seconds)
    if seconds < 59.95:
        return f"{seconds:.1f}s"
    minutes, secs = divmod(int(round(seconds)), 60)
    return f"{minutes}m {secs:02d}s"


def _can_encode(stream: TextIO, text: str) -> bool:
    try:
        text.encode(getattr(stream, "encoding", None) or "ascii")
        return True
    except (UnicodeEncodeError, LookupError):
        return False


class CliProgress:
    def __init__(self, stream: TextIO | None = None, clock: Callable[[], float] = time.monotonic,
                 rng: random.Random | None = None, interactive: bool | None = None,
                 unicode: bool | None = None, interval: float = INTERVAL):
        self.stream = stream or sys.stderr
        self.clock = clock
        self.rng = rng or random.Random()
        if interactive is None:
            isatty = getattr(self.stream, "isatty", None)
            interactive = bool(isatty and isatty())
        self.interactive = interactive
        if unicode is None:
            unicode = _can_encode(self.stream, UNICODE_FRAMES + "✓✗…")
        self.frames = UNICODE_FRAMES if unicode else ASCII_FRAMES
        self.ok_mark, self.fail_mark = ("✓", "✗") if unicode else ("*", "x")
        self.unicode = unicode
        self.interval = interval

        self._lock = threading.Lock()
        self._last_line: dict[Phase, str] = {}
        self._phase: Phase | None = None
        self._line = ""
        self._phase_started = 0.0
        self._drawn = 0                     # width of what's on the current line
        self._stop: threading.Event | None = None
        self._thread: threading.Thread | None = None
        self._turn_started: float | None = None
        self._paused = 0.0
        self._engine_started: float | None = None
        self._phases_in_turn = 0

    # ---- turn ------------------------------------------------------------------
    def start_turn(self) -> None:
        self._turn_started = self.clock()
        self._paused = 0.0
        self._engine_started = None
        self._phases_in_turn = 0

    def end_turn(self) -> None:
        """Stop anything still drawing and print the total (only if an LLM phase ran)."""
        if self._phase is not None:
            self._finish(Status.FAILED)
        if self._engine_started is not None:
            self._paused += self.clock() - self._engine_started
            self._engine_started = None
        if self._turn_started is None:
            return
        total = self.clock() - self._turn_started - self._paused
        self._turn_started = None
        if self._phases_in_turn:
            self._write(f"Total {format_seconds(total)}\n")

    # ---- events ----------------------------------------------------------------
    def __call__(self, event: Event) -> None:
        if event.phase is Phase.ENGINE:
            if event.status is Status.START:
                if self._phase is not None:
                    self._finish(Status.FAILED)
                self._engine_started = self.clock()
            elif self._engine_started is not None:
                self._paused += self.clock() - self._engine_started
                self._engine_started = None
            return
        if event.phase not in LINES:
            return
        if event.status is Status.START:
            if self._phase is not None:
                self._finish(Status.END)
            self._begin(event.phase)
        elif event.phase is self._phase:
            self._finish(event.status)

    # ---- drawing ---------------------------------------------------------------
    def pick(self, phase: Phase) -> str:
        """A random line for `phase`, never the same one twice in a row."""
        options = [s for s in LINES[phase] if s != self._last_line.get(phase)] or list(LINES[phase])
        line = self.rng.choice(options)
        self._last_line[phase] = line
        return line if self.unicode else line.replace("…", "...")

    def _begin(self, phase: Phase) -> None:
        self._phase = phase
        self._line = self.pick(phase)
        self._phase_started = self.clock()
        self._phases_in_turn += 1
        if self.interactive:
            self._stop = threading.Event()
            self._thread = threading.Thread(target=self._spin, args=(self._stop,), daemon=True)
            self._draw(0)
            self._thread.start()

    def _spin(self, stop: threading.Event) -> None:
        i = 1
        while not stop.wait(self.interval):
            self._draw(i)
            i += 1

    def _draw(self, i: int) -> None:
        with self._lock:
            if self._phase is None:
                return
            elapsed = format_seconds(self.clock() - self._phase_started)
            self._redraw(f"{self.frames[i % len(self.frames)]} {self._line} {elapsed}")

    def _finish(self, status: Status) -> None:
        if self._stop is not None:
            self._stop.set()
        if self._thread is not None:
            self._thread.join()
        self._stop = self._thread = None
        elapsed = format_seconds(self.clock() - self._phase_started)
        mark = self.ok_mark if status is Status.END else self.fail_mark
        text = f"{mark} {self._line} {elapsed}"
        with self._lock:
            self._phase = None
            if self.interactive:
                self._redraw(text)
                self._drawn = 0
                self.stream.write("\n")
                self.stream.flush()
            else:
                self._write(text + "\n")

    def _redraw(self, text: str) -> None:
        pad = max(0, self._drawn - len(text))
        self.stream.write("\r" + text + " " * pad)
        self.stream.flush()
        self._drawn = len(text)

    def _write(self, text: str) -> None:
        self.stream.write(text)
        self.stream.flush()


__all__ = ["CliProgress", "LINES", "format_seconds"]
