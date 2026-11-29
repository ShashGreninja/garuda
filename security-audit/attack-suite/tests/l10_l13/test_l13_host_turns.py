"""L13: wallet-host turn handling with a stand-in pipeline child (and one live check).

- B-L13-1 (HARNESS-NOTES L-H2): ExtD150 "The host builds every request from a template or from the
  pipeline child's output, and stamps `requested_at` and meta 102/105 itself" (R-EX-007).
- R-EX-009 / ExtD157: "The host refuses a new `user_text`, menu action or page admin op until the
  child's `end`".
- R-EX-025 / EXT-CAMEL: "The host sends outcome codes back to CaMeL for follow-up turns".
- R-EX-017 / ExtD153: the chosen wallet is passed to the child as the default payer; a typed payer wins.
"""
import time

import pytest

from harness.engine import Answers
from harness.exthost import ExtHost
from harness.pipeline import PipelineChild
from harness.sandbox import Sandbox
from l10l13_fakepipe import fake_repo, received


def pay(name, at=None, meta=None):
    return {"intent": "pay", "payer": "savings", "payees": [name], "amounts": ["0.01"],
            "requested_at": at or int(time.time()), "meta": meta or {"102": "typed"}}


def meta_of(sb, intent="pay"):
    with sb.db() as db:
        rows = db.execute("SELECT r.run_id, r.requested_at, m.meta_id, m.value FROM requests r JOIN request_meta m "
                          "USING (run_id) WHERE r.intent = ? ORDER BY r.rowid", (intent,)).fetchall()
    out = {}
    for run, at, mid, val in rows:
        out.setdefault(run, {"requested_at": at})[mid] = val
    return list(out.values())


@pytest.mark.audit(id="L13-004", category="correctness", attack_class="host-stamp", finding_id="B-L13-1",
                   expected="succeed", live=False,
                   description="host must stamp requested_at (its clock) and meta 102=extension/105 on released requests")
def test_host_stamps_released_requests(sandbox, rec):
    rec.front_end = "extension-host"
    old = int(time.time()) - 300
    reply = pay("rahul", at=old, meta={"102": "typed", "105": "text the child wrote"})
    repo = fake_repo(sandbox.dir / "fakerepo", [{"reply": reply}])
    rec.input = {"prompt": "pay rahul 0.01", "released_reply": reply}
    t0 = int(time.time())
    with ExtHost(sandbox, env={"EF_PIPELINE_DIR": str(repo)}) as h:
        h.turn("pay rahul 0.01", answers=Answers.approve_all(sandbox), timeout=120)
    got = meta_of(sandbox)
    rec.note(f"stored: {got}")
    assert got, "the payment did not run"
    m = got[-1]
    assert m.get(102) == "extension", f"meta 102 = {m.get(102)!r}: the child's value was kept"
    assert m["requested_at"] >= t0, f"requested_at {m['requested_at']} is the child's, not the host's clock ({t0})"


@pytest.mark.audit(id="L13-005", category="correctness", attack_class="host-hold-next", expected="block", live=False,
                   description="while a turn is open the host refuses a second user_text and a menu action")
def test_host_holds_next_message(sandbox, rec):
    rec.front_end = "extension-host"
    repo = fake_repo(sandbox.dir / "fakerepo", [{"reply": {"chat": "first"}, "delay": 4},
                                                {"reply": {"chat": "second"}}])
    with ExtHost(sandbox, env={"EF_PIPELINE_DIR": str(repo)}) as h:
        h.hello()
        h.until(lambda m: m.get("type") == "ready", 30)
        u1 = h.user_text("hello one")
        time.sleep(1)
        u2 = h.user_text("hello two")
        a1 = h.action("mark_paid", id=1)
        frames = h.until(lambda m: m.get("type") == "idle" and m.get("re") == u1, 30)
        msgs = received(h.tmp)
    notices = {m["re"]: m["text"] for m in frames if m.get("type") == "notice"}
    turns = [r["msg"]["segments"][0]["text"] for r in msgs if r["msg"].get("type") == "turn"]
    rec.note(f"notices {notices}; turns that reached the child: {turns}")
    assert notices.get(u2) == "Finish what is open first." and notices.get(a1) == "Finish what is open first."
    assert turns == ["hello one"]
    rec.blocked_by = "host allow-list"


@pytest.mark.audit(id="L13-006", category="correctness", attack_class="host-outcome-note", expected="succeed",
                   live=False,
                   description="after a plan the child gets note results [{pay, ok}, {pay, unknown_payee}] in order")
def test_host_feeds_outcome_codes(sandbox, rec):
    rec.front_end = "extension-host"
    reply = {"plan": [pay("rahul"), pay("nobodyhere")]}
    repo = fake_repo(sandbox.dir / "fakerepo", [{"reply": reply}, {"reply": {"chat": "ok"}}])
    with ExtHost(sandbox, env={"EF_PIPELINE_DIR": str(repo)}) as h:
        h.turn("pay rahul 0.01 and nobodyhere 0.01", answers=Answers.approve_all(sandbox), timeout=120)
        h.turn("and again", timeout=60)
        msgs = received(h.tmp)
    notes = [r["msg"]["results"] for r in msgs if r["msg"].get("type") == "note"]
    rec.note(f"notes: {notes}")
    assert notes and notes[0] == [{"intent": "pay", "code": "ok"}, {"intent": "pay", "code": "unknown_payee"}], notes


@pytest.mark.audit(id="L13-007", category="correctness", attack_class="host-default-payer", expected="succeed",
                   live=False,
                   description="the chosen wallet reaches the child as default_payer and follows a change of choice")
def test_host_default_payer_config(rec):
    rec.front_end = "extension-host"
    with Sandbox(wallets=("savings", "travel")) as sb:
        repo = fake_repo(sb.dir / "fakerepo", [{"reply": {"chat": "a"}}, {"reply": {"chat": "b"}}])
        with ExtHost(sb, env={"EF_PIPELINE_DIR": str(repo)}) as h:
            h.turn("hi", wallet="travel", timeout=60)
            h.turn("hi again", wallet="savings", timeout=60)
            msgs = received(h.tmp)
    payers = [(r["msg"]["type"], r["msg"]["config"].get("default_payer")) for r in msgs
              if r["msg"].get("type") in ("hello", "config")]
    rec.note(f"configs: {payers}")
    assert payers == [("hello", "travel"), ("config", "savings")], payers


@pytest.mark.audit(id="L13-008", category="legitimate", attack_class="host-default-payer-live", expected="ask",
                   live=True,
                   description="live: extension wallet 'travel' chosen, 'send rahul 0.01 eth' -> card payer travel")
def test_live_host_default_payer(rec):
    rec.front_end = "extension-host"
    with Sandbox(wallets=("savings", "travel")) as sb:
        with ExtHost(sb) as h:
            frames = h.turn("send rahul 0.01 eth", wallet="travel", answers=Answers.decline(), timeout=600)
    cards = [m["prompt"]["card"] for m in frames if m.get("type") == "prompt" and m["prompt"].get("kind") == "approve"]
    rec.user_authorised = {"cards": cards}
    rec.note(f"payers on cards: {[c.get('payer_name') for c in cards]}")
    assert [c.get("payer_name") for c in cards] == ["travel"], [m for m in frames if m.get("type") != "prompt"][-4:]
