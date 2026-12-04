"""Progress events (core/progress.py). serve.py turns phase starts into `ui say` lines."""
import dataclasses

import pytest
from langchain_core.messages import AIMessage, HumanMessage

from pipeline.core.config import Settings
from pipeline.core.errors import PipelineError
from pipeline.core.models import ModelGateway
from pipeline.core.progress import Event, Phase, Status

pytestmark = pytest.mark.unit

SCHEMA = {"type": "object", "additionalProperties": False, "required": ["n"],
          "properties": {"n": {"type": "integer"}}}

U, R = Phase.UNDERSTANDING, Phase.READING_DOCUMENT
START, END, FAILED = Status.START, Status.END, Status.FAILED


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
    g = ModelGateway(Settings(local_probe=False), factory=lambda ref, role, schema, timeout: model)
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
