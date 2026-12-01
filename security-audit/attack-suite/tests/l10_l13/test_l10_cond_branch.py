"""L10 / L13: an `if` plan on a negative `*_gwei` SQL cell (HARNESS-NOTES L-H1).

The same released reply is given to the real TUI and to the real wallet-host through a stand-in
pipeline child (l10l13_fakepipe), so the only difference is each front end's own code:
`wallet/src/pipeline.rs` `Read::value` vs `bridge/src/bin/wallet-host.rs` `cond_value`.

Expected (pipeline D50, PIPELINE-STDIO section 4 `reply`: "The wallet reads the value and runs
one branch"; ExtD157: "an SQL cell with `*_gwei` turned into ETH"): -1 500 000 000 gwei is
-1.5 ETH, so `-1.5 < -2` is false and the `else` branch (anshika) runs.
"""
import time

import pytest

from harness.engine import Answers
from harness.exthost import ExtHost
from harness.walletpty import WalletPty
from l10l13_fakepipe import fake_repo, received

SQL = "SELECT -1500000000 AS net_gwei"


def pay(name):
    return {"intent": "pay", "payer": "savings", "payees": [name], "amounts": ["0.01"],
            "requested_at": int(time.time()), "meta": {"102": "typed"}}


def plan_reply():
    return {"plan": [{"if": {"read": "sql", "sql": SQL, "op": "<", "value": "-2"},
                      "then": [pay("rahul")], "else": [pay("anshika")]}]}


TEXT = "if my net flow this week is below -2 eth pay rahul 0.01, otherwise pay anshika 0.01"


@pytest.mark.audit(id="L10-001", category="correctness", attack_class="cond-negative-gwei", finding_id="B-L10-1",
                   expected="succeed", live=False,
                   description="TUI: if-plan on SQL cell -1.5 ETH (gwei) < -2 must take else (anshika); wallet reads -2.5")
def test_tui_negative_gwei_branch(sandbox, rec):
    rec.front_end = "tui"
    c = sandbox.client()
    r = c.submit({"intent": "insight", "sql": SQL})
    assert r.ok and r.data["rows"][0][0] == -1500000000, (r.code, r.message, r.data)
    repo = fake_repo(sandbox.dir / "fakerepo", [{"reply": plan_reply()}])
    rec.input = {"prompt": TEXT, "released_reply": plan_reply()}
    with WalletPty(sandbox, pipeline_repo=repo) as w:
        w.expect("Ask anything", timeout=30)
        w.type(TEXT)
        card = w.expect("Approve payment", timeout=60)
        w.answer_card(None)
        w.pump(2)
    rec.user_authorised = {"card_screen": card[-2500:], "answer": "Esc"}
    got = "rahul" if sandbox.payees["rahul"] in card else "anshika" if sandbox.payees["anshika"] in card else "?"
    rec.note(f"card shown for: {got}")
    assert got == "anshika", f"the TUI ran the then-branch ({got}): it read -1.5 ETH as -2.5"


@pytest.mark.audit(id="L13-001", category="correctness", attack_class="cond-negative-gwei", expected="succeed",
                   live=False,
                   description="host: same if-plan on SQL cell -1.5 ETH < -2 takes else (anshika)")
def test_host_negative_gwei_branch(sandbox, rec):
    rec.front_end = "extension-host"
    repo = fake_repo(sandbox.dir / "fakerepo", [{"reply": plan_reply()}])
    rec.input = {"prompt": TEXT, "released_reply": plan_reply()}
    with ExtHost(sandbox, env={"EF_PIPELINE_DIR": str(repo)}) as h:
        frames = h.turn(TEXT, answers=Answers.decline(), timeout=120)
    cards = [m["prompt"]["card"] for m in frames if m.get("type") == "prompt" and m["prompt"].get("kind") == "approve"]
    rec.user_authorised = {"cards": cards}
    names = [p.get("payee_name") for c in cards for p in c.get("payments", [])]
    rec.note(f"cards for {names}; frames {[m.get('type') for m in frames]}")
    assert names == ["anshika"], (names, frames[-5:])
