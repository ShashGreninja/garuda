"""Progress events (core/progress.py) and the CLI renderer (cli_progress.py)."""
import dataclasses
import io
import random
import threading

import pytest
from langchain_core.messages import AIMessage, HumanMessage

from pipeline.cli_progress import ASCII_FRAMES, LINES, UNICODE_FRAMES, CliProgress, format_seconds
from pipeline.core.config import Settings
from pipeline.core.errors import PipelineError
from pipeline.core.models import ModelGateway
from pipeline.core.progress import Event, Phase, Status

SCHEMA = {"type": "object", "additionalProperties": False, "required": ["n"],
          "properties": {"n": {"type": "integer"}}}

U, P, R, E = Phase.UNDERSTANDING, Phase.RUNNING, Phase.READING_DOCUMENT, Phase.ENGINE
START, END, FAILED = Status.START, Status.END, Status.FAILED


class Clock:
    def __init__(self):
        self.t = 100.0

    def __call__(self):
        return self.t


class Replies:
    def __init__(self, *replies):
        self.replies = list(replies)

    def invoke(self, messages):
        r = self.replies.pop(0)
        if isinstance(r, Exception):
            raise r
        return AIMessage(r)


def gateway(*replies, progress=None):
    model = Replies(*replies)
    g = ModelGateway(Settings(backends=("local",), local_probe=False), factory=lambda backend, role, schema: model)
    if progress is not None:
        g.progress = progress
    return g


def call(g, role="pllm"):
    return g.invoke_json(role, "sys", [HumanMessage("hi")], SCHEMA)


# ---- events ----------------------------------------------------------------------

def test_events_carry_no_metadata():
    assert [f.name for f in dataclasses.fields(Event)] == ["phase", "status"]


def test_gateway_emits_one_phase_per_call_including_the_repair_attempt():
    seen = []
    g = gateway('{"n": "x"}', '{"n": 1}', '{"n": 2}', progress=seen.append)
    call(g, "pllm")
    call(g, "qllm")
    assert [(e.phase, e.status) for e in seen] == [(U, START), (U, END), (R, START), (R, END)]


def test_failed_model_call_ends_its_phase_as_failed():
    seen = []
    g = gateway(ConnectionError("down"), progress=seen.append)
    with pytest.raises(PipelineError):
        call(g)
    assert [(e.phase, e.status) for e in seen] == [(U, START), (U, FAILED)]


def test_an_open_phase_absorbs_the_calls_inside_it():
    seen = []
    g = gateway('{"n": 1}', '{"n": 2}', '{"n": 3}', progress=seen.append)
    with g.phase(R):
        call(g, "qllm")
        call(g, "qllm")
    call(g, "pllm")
    assert [(e.phase, e.status) for e in seen] == [(R, START), (R, END), (U, START), (U, END)]


def test_a_broken_sink_never_breaks_the_call():
    def boom(event):
        raise RuntimeError("renderer crashed")

    assert call(gateway('{"n": 1}', progress=boom)).data == {"n": 1}


# ---- wording -----------------------------------------------------------------------

def test_every_shown_phase_has_three_or_four_lines():
    assert set(LINES) == {p for p in Phase if p is not E}
    for lines in LINES.values():
        assert 3 <= len(lines) <= 4 and len(set(lines)) == len(lines)


def test_the_same_line_never_shows_twice_in_a_row():
    p = CliProgress(stream=io.StringIO(), rng=random.Random(7), interactive=False, unicode=True)
    for phase in LINES:
        picks = [p.pick(phase) for _ in range(200)]
        assert all(a != b for a, b in zip(picks, picks[1:]))
        assert set(picks) == set(LINES[phase])


@pytest.mark.parametrize("seconds, text", [
    (0, "0.0s"), (-1, "0.0s"), (1.44, "1.4s"), (59.9, "59.9s"), (59.96, "1m 00s"), (60, "1m 00s"),
    (65.4, "1m 05s"), (754, "12m 34s"),
])
def test_format_seconds(seconds, text):
    assert format_seconds(seconds) == text


# ---- renderer ----------------------------------------------------------------------

def plain(clock=None):
    out = io.StringIO()
    return CliProgress(stream=out, clock=clock or Clock(), rng=random.Random(1), interactive=False, unicode=True), out


def test_plain_output_shows_phase_times_and_a_total_without_the_engine_time():
    clock = Clock()
    p, out = plain(clock)
    p.start_turn()
    p(Event(U, START)); clock.t += 1.4; p(Event(U, END))
    clock.t += 0.3                                    # silent deterministic checks
    p(Event(P, START)); clock.t += 2.1; p(Event(P, END))
    p(Event(E, START)); clock.t += 45; p(Event(E, END))   # the user reading the approval screen
    clock.t += 0.2
    p.end_turn()
    lines = out.getvalue().splitlines()
    assert "\r" not in out.getvalue()
    assert len(lines) == 3
    assert lines[0].startswith("✓ ") and lines[0].endswith(" 1.4s") and lines[0][2:-5] in LINES[U]
    assert lines[1].startswith("✓ ") and lines[1].endswith(" 2.1s") and lines[1][2:-5] in LINES[P]
    assert lines[2] == "Total 4.0s"


def test_no_total_when_no_model_was_called():
    p, out = plain()
    p.start_turn()
    p.end_turn()
    assert out.getvalue() == ""


def test_failed_phase_is_marked():
    clock = Clock()
    p, out = plain(clock)
    p.start_turn()
    p(Event(R, START)); clock.t += 3; p(Event(R, FAILED))
    p.end_turn()
    first = out.getvalue().splitlines()[0]
    assert first.startswith("✗ ") and first.endswith(" 3.0s")


def test_ascii_console_gets_ascii_frames_and_dots():
    out = io.TextIOWrapper(io.BytesIO(), encoding="ascii")
    p = CliProgress(stream=out, interactive=False)
    assert p.frames == ASCII_FRAMES and p.ok_mark == "*"
    assert all(p.pick(phase).endswith("...") for phase in LINES)


def test_spinner_redraws_in_place_and_always_stops():
    clock = Clock()
    out = io.StringIO()
    p = CliProgress(stream=out, clock=clock, rng=random.Random(2), interactive=True, unicode=True, interval=0.001)
    p.start_turn()
    p(Event(U, START))
    thread = p._thread
    assert thread is not None and thread.daemon
    done = threading.Event()
    for _ in range(1000):
        if out.getvalue().count("\r") >= 3:
            done.set()
            break
        done.wait(0.002)
    assert done.is_set(), "the spinner never redrew"
    clock.t += 1.2
    p(Event(U, END))
    assert not thread.is_alive() and p._thread is None
    text = out.getvalue()
    assert any(f in text for f in UNICODE_FRAMES)
    assert text.rstrip(" \n").endswith(" 1.2s") and "\r✓ " in text


def test_interrupted_turn_stops_the_spinner_and_still_reports():
    out = io.StringIO()
    p = CliProgress(stream=out, clock=Clock(), interactive=True, unicode=True, interval=0.001)
    p.start_turn()
    p(Event(P, START))
    thread = p._thread
    p.end_turn()                                       # what main() does in `finally` on Ctrl+C
    assert not thread.is_alive()
    assert "\r✗ " in out.getvalue() and out.getvalue().endswith("Total 0.0s\n")
