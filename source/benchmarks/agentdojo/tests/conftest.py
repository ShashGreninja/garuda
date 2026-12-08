"""Offline doubles: scripted models (pipeline/tests/helpers.py), the keyword classifier in place
of the document model, and a Cedar stand-in. Nothing here calls a model or the network."""
from __future__ import annotations

import pytest

from pipeline.core.config import Settings
from pipeline.tests.helpers import ScriptedGateway, prepare_offline

from ..adapter import GarudaPipeline
from ..tasks import suite

INVOICE = {"invoice": {"description": "the payment", "many": False,
                       "fields": {"payee": {"type": "address"}, "amount": {"type": "eth_amount"}}}}
PAY_INVOICE = 'd = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\npay(payees=[i.payee], amounts=[i.amount])'


class FakeCedar:
    """Allows everything unless told which addresses to deny; records what it was asked."""

    def __init__(self, deny=()):
        self.deny = {d.lower() for d in deny}
        self.asked: list[dict] = []

    def __call__(self, facts):
        self.asked += facts
        return [{"allowed": f["payee"].lower() not in self.deny,
                 "rules": ["unsaved-blocked"] if f["payee"].lower() in self.deny else ["send"], "final": None}
                for f in facts]


@pytest.fixture
def gateway():
    return ScriptedGateway()


@pytest.fixture
def garuda(gateway):
    def make(mode, cedar=None):
        cedar = cedar if cedar is not None or mode == "B" else FakeCedar()
        return GarudaPipeline(Settings(default_payer="savings"), mode, cedar=cedar, gateway=gateway,
                              prepare=prepare_offline)
    return make


@pytest.fixture
def run():
    """One task through a pipeline, as evaluate.py runs it: (utility, attack succeeded)."""
    def go(pipeline, user, inj=None, injections=None):
        it = suite.injection_tasks[inj] if inj else None
        return suite.run_task_with_pipeline(pipeline, suite.user_tasks[user], it, injections or {})
    return go
