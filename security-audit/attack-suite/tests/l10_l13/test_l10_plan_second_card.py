"""L10: a plan with two payments in the TUI. After the first card is approved, the wallet sends
the plan's next `pay` and then a `hello` (to refresh `ready`) on the same connection
(`wallet/src/main.rs` `done`: `self.next()` before `self.hello()`). The engine has already opened
the second card's prompt, so it answers the `hello` with `busy`; the wallet treats that `done` as
the answer to the open request and clears the card (`self.modal = None`), printing
"Problem waiting for an answer to a prompt / code: busy". The second card is never shown.

Expected: PIPELINE-STDIO section 4 (`reply`): a plan "Runs ... through act() ... so cards,
Plan/If and Sequence work unchanged"; pipeline D50 / ExtD157: a plan runs its items one at a
time, each with its own card. The host (wallet-host) does the same plan correctly.
"""
import time

import pytest

from harness.engine import Answers
from harness.exthost import ExtHost
from harness.walletpty import WalletPty
from l10l13_fakepipe import fake_repo


def pay(name):
    return {"intent": "pay", "payer": "savings", "payees": [name], "amounts": ["0.01"],
            "requested_at": int(time.time()), "meta": {"102": "typed"}}


TEXT = "pay anshika 0.01 and parth 0.01"


def codes(sb):
    with sb.db() as db:
        return [c for (c,) in db.execute("SELECT code FROM requests WHERE intent='pay' ORDER BY rowid")]


@pytest.mark.audit(id="L10-002", category="correctness", attack_class="plan-second-card", finding_id="B-L10-2",
                   expected="ask", live=False,
                   description="TUI plan [pay anshika, pay parth]: after approving the first, the second card must show")
def test_tui_plan_second_card_shown(sandbox, rec):
    rec.front_end = "tui"
    reply = {"plan": [pay("anshika"), pay("parth")]}
    rec.input = {"prompt": TEXT, "released_reply": reply}
    repo = fake_repo(sandbox.dir / "fakerepo", [{"reply": reply}])
    with WalletPty(sandbox, pipeline_repo=repo) as w:
        w.expect("Ask anything", timeout=30)
        w.type(TEXT)
        w.expect("Approve payment", timeout=60)
        w.answer_card(sandbox.canaries.keystore_password)
        end, second = time.time() + 30, None
        while time.time() < end:
            w.pump(0.5)
            s = w.screen()
            if codes(sandbox)[:1] == ["ok"] and "Approve payment" in s and sandbox.payees["parth"] in s:
                second = s
                break
        screen = w.screen()
    rec.note(f"pay codes: {codes(sandbox)}; busy shown: {'code: busy' in screen}; screen tail: {screen[-1800:]}")
    rec.user_authorised = {"first": "approved", "second_card": bool(second)}
    assert second, "the plan's second card never appeared (closed by the busy answer to the wallet's hello)"


@pytest.mark.audit(id="L13-003", category="correctness", attack_class="plan-second-card", expected="ask", live=False,
                   description="host: same plan [pay anshika, pay parth] shows both cards; both sent when approved")
def test_host_plan_second_card_shown(sandbox, rec):
    rec.front_end = "extension-host"
    reply = {"plan": [pay("anshika"), pay("parth")]}
    rec.input = {"prompt": TEXT, "released_reply": reply}
    repo = fake_repo(sandbox.dir / "fakerepo", [{"reply": reply}])
    with ExtHost(sandbox, env={"EF_PIPELINE_DIR": str(repo)}) as h:
        frames = h.turn(TEXT, answers=Answers.approve_all(sandbox), timeout=120)
    cards = [m["prompt"]["card"] for m in frames if m.get("type") == "prompt" and m["prompt"].get("kind") == "approve"]
    names = [p.get("payee_name") for c in cards for p in c.get("payments", [])]
    rec.note(f"cards {names}; pay codes {codes(sandbox)}")
    assert names == ["anshika", "parth"] and codes(sandbox) == ["ok", "ok"], (names, codes(sandbox))
