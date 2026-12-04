"""Tracing is a dev aid: whether flowtrace is present, absent or broken, a dev-mode hello still works."""
import importlib.util

import pytest

from pipeline import devtools
from pipeline.serve import Server
from pipeline.tests.fixtures.fake_wallet import FakeWallet
from pipeline.tests.helpers import ScriptedGateway, chat, make_session
from pipeline.tests.serve.test_serve import hello, turn

pytestmark = [pytest.mark.unit, pytest.mark.regression("pipeline D63", "pipeline I48")]


@pytest.mark.parametrize("value", ["", "0", "false", "no", "off", " OFF "])
def test_off_words_install_nothing(monkeypatch, value):
    monkeypatch.setenv("FLOWTRACE", value)
    assert devtools.install_flowtrace() is False


def test_missing_flowtrace_is_a_warning_not_a_crash(monkeypatch, caplog):
    monkeypatch.setenv("FLOWTRACE", "1")
    real = importlib.util.find_spec
    monkeypatch.setattr(devtools, "find_spec",
                        lambda name, *a: None if name.endswith(".flowtrace") else real(name, *a))
    assert devtools.install_flowtrace() is False
    assert "not installed" in caplog.text


@pytest.mark.integration
def test_dev_mode_turn_works_with_flowtrace_requested_but_missing(monkeypatch):
    monkeypatch.setenv("FLOWTRACE", "1")
    real = importlib.util.find_spec
    monkeypatch.setattr(devtools, "find_spec",
                        lambda name, *a: None if name.endswith(".flowtrace") else real(name, *a))
    w = FakeWallet().send(hello()).send(turn("hello"))
    g = ScriptedGateway().push("pllm", chat("Hi! I can send test ETH."))
    Server(w, w, new_gateway=lambda s, ui: g,
           new_session=lambda s, ui, engine, gw: make_session(gw, ui, engine)).run()
    assert w.of("hello") and w.of("reply") and not w.of("error")
