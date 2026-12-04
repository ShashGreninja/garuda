"""Chromium's own sandbox is used where it starts, with a fallback that keeps web pages readable (pipeline D125)."""
import pytest

from pipeline.readers.web.browser import NO_SANDBOX, launch

pytestmark = [pytest.mark.unit, pytest.mark.regression("pipeline D125")]


class Boom(Exception):
    pass


class Chromium:
    def __init__(self, sandbox_works=True, missing=False):
        self.calls, self.sandbox_works, self.missing = [], sandbox_works, missing

    def launch(self, **kw):
        self.calls.append(kw)
        if self.missing:
            raise Boom("Executable doesn't exist at /x/chrome")
        if kw["chromium_sandbox"] and not self.sandbox_works:
            raise Boom("No usable sandbox! Update your kernel or see chromium docs")
        return "browser"


def test_the_sandbox_is_asked_for_first():
    c = Chromium()
    assert launch(c, Boom) == "browser"
    assert c.calls == [{"headless": True, "chromium_sandbox": True}]


def test_without_a_usable_sandbox_it_falls_back_and_says_so(capsys):
    c = Chromium(sandbox_works=False)
    assert launch(c, Boom) == "browser"
    assert [k["chromium_sandbox"] for k in c.calls] == [True, False]
    assert NO_SANDBOX in capsys.readouterr().err


def test_a_missing_browser_is_not_retried():
    c = Chromium(missing=True)
    with pytest.raises(Boom):
        launch(c, Boom)
    assert len(c.calls) == 1
