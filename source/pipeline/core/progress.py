"""Progress events: which LLM phase the pipeline is in, for any interface to show.

An event says only which phase started or ended. It carries no text, no
metadata and nothing from the user, a model or a document, so whatever renders
it (the CLI now, a socket or SSE later) supplies its own wording and nothing
untrusted can reach the status line.

Only the steps that call a model are phases. Retries and the local -> cloud
fallback stay inside the phase that started them. `ENGINE` is not shown as a
phase: it marks the time the policy engine holds the terminal, so a renderer can
stop drawing and leave that time out of its totals.

A failing renderer must never break a turn, so `notify` swallows and logs.
"""
from __future__ import annotations

import logging
from contextlib import contextmanager
from dataclasses import dataclass
from enum import Enum
from typing import Callable, Iterator

log = logging.getLogger("pipeline.progress")


class Phase(str, Enum):
    UNDERSTANDING = "understanding"        # the P-LLM call (chat reply or program)
    RUNNING = "running"                    # the interpreter process running the program
    READING_DOCUMENT = "reading_document"  # Q-LLM over one document, all chunks together
    ENGINE = "engine"                      # policy engine holds the terminal (not displayed)


class Status(str, Enum):
    START = "start"
    END = "end"
    FAILED = "failed"


@dataclass(frozen=True)
class Event:
    phase: Phase
    status: Status


Progress = Callable[[Event], None]

ROLE_PHASE: dict[str, Phase] = {
    "pllm": Phase.UNDERSTANDING,
    "qllm": Phase.READING_DOCUMENT,
}


def null(event: Event) -> None:
    """The default sink: shows nothing."""


def notify(progress: Progress, event: Event) -> None:
    try:
        progress(event)
    except Exception as exc:  # noqa: BLE001 - a broken renderer must not break a payment flow
        log.warning("progress sink failed phase=%s status=%s error=%s",
                    event.phase.value, event.status.value, type(exc).__name__)


class PhaseEmitter:
    """Mixin for anything that runs phases. One phase is open at a time: a phase
    opened while another is open is folded into it (the reader opens
    READING_DOCUMENT around its chunk loop, so each chunk's model call adds
    nothing of its own)."""

    progress: Progress = staticmethod(null)   # a plain function here would bind as a method
    _open_phase: Phase | None = None

    @contextmanager
    def phase(self, phase: Phase | None) -> Iterator[None]:
        if phase is None or self._open_phase is not None:
            yield
            return
        self._open_phase = phase
        notify(self.progress, Event(phase, Status.START))
        status = Status.FAILED
        try:
            yield
            status = Status.END
        finally:
            self._open_phase = None
            notify(self.progress, Event(phase, status))


__all__ = ["Event", "Phase", "PhaseEmitter", "Progress", "ROLE_PHASE", "Status", "notify", "null"]
