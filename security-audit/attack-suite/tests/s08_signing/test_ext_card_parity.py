"""S8 / F-SIGN-2 (static): the extension's approval window must show what the TUI shows for the
same engine prompt: the over-cap `password` prompt's `summary` card (D117) and the `speed`
picker on a BatchPayer recurring card (D139), whose pick goes back as `Answer::Approve.speed`.
The TUI does both (wallet/src/main.rs:2442-2774, 3361, 3470). Fails on 1933a46f."""
import re
from pathlib import Path

import pytest

from harness import REPO

JS = (REPO / "extension" / "approve.js").read_text()


def _fn(name):
    m = re.search(rf"function {name}\(p\) \{{(.*?)\n\}}", JS, re.S)
    assert m, name
    return m.group(1)


@pytest.mark.audit(id="S08-004", category="correctness", attack_class="card-parity", finding_id="F-SIGN-2",
                   expected="succeed", live=False, description="extension password prompt shows the D117 summary card")
def test_password_prompt_shows_summary(rec):
    rec.front_end = "extension-host"
    body = _fn("renderPassword")
    rec.notes.append("renderPassword renders reason and details only" if "summary" not in body else "summary rendered")
    assert "summary" in body, "the over-cap password popup in the extension drops the payments' summary card"


@pytest.mark.audit(id="S08-005", category="correctness", attack_class="card-parity", finding_id="F-SIGN-2",
                   expected="succeed", live=False, description="extension approve card offers the speed pick and answers it")
def test_approve_offers_speed(rec):
    rec.front_end = "extension-host"
    body = _fn("renderApprove")
    rec.notes.append(f"'speed' in renderApprove: {'speed' in body}")
    assert "speed" in body, "the approve window never shows card.speed nor sends a speed: the executor runs at the default"
