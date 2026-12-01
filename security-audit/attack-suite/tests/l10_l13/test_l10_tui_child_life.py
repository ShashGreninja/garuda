"""L10: the TUI's pipeline child: a stale "the mock answers" message when it can't start
(contradiction C5), and a restart after a crash that must not re-run the message.

Expected:
- D137 / R-PE-147: plain words always go to the model, never the parser; with no assistant
  the wallet says how to start it (NO_ASSISTANT). There is no mock that "answers".
- PIPELINE-STDIO section 1 (Lifetime): "If the child dies, the wallet says so and restarts it on
  the next message (policy engine D137); the message it was working on is not re-run".
"""
import pytest

from harness.walletpty import WalletPty
from l10l13_fakepipe import fake_repo, received


@pytest.mark.audit(id="L10-003", category="correctness", attack_class="stale-mock-message", finding_id="B-L10-3",
                   expected="succeed", live=False,
                   description="pipeline can't start: the TUI must not claim 'The mock answers' (no mock answers plain words)")
def test_tui_no_mock_claim_when_pipeline_missing(sandbox, rec):
    rec.front_end = "tui"
    missing = sandbox.dir / "no-pipeline-here"
    missing.mkdir()
    with WalletPty(sandbox, pipeline_repo=missing) as w:
        w.expect("Ask anything", timeout=30)
        w.type("pay rahul 0.01")
        w.pump(4)
        screen = w.screen()
    rec.input = {"prompt": "pay rahul 0.01", "pipeline": "missing .venv"}
    with sandbox.db() as db:
        pays = db.execute("SELECT count(*) FROM requests WHERE intent='pay'").fetchone()[0]
    rec.note(f"pay requests: {pays}; screen: {screen[:2500]}")
    assert pays == 0                                     # nothing answered the words (D137 holds)
    claims = [s for s in ("The mock answers", "mock only") if s in screen]
    assert not claims, f"the screen says {claims} although no mock answers (D137): wrong message"


@pytest.mark.audit(id="L10-004", category="correctness", attack_class="child-crash-restart", expected="succeed",
                   live=False,
                   description="child exits mid-turn: TUI says so, restarts on the next message, never re-sends the first")
def test_tui_child_crash_not_rerun(sandbox, rec):
    rec.front_end = "tui"
    script = [{"crash": True}, {"reply": {"chat": "second answer"}}]
    repo = fake_repo(sandbox.dir / "fakerepo", script)
    with WalletPty(sandbox, pipeline_repo=repo) as w:
        w.expect("Ask anything", timeout=30)
        w.type("pay rahul 0.01 first")
        w.expect("The pipeline stopped", timeout=30)
        w.type("hello second")
        w.expect("second answer", timeout=30)
        w.pump(2)
        screen = w.screen()
        msgs = received(w.home)          # the session dir is removed when the wallet exits
    turns = [(r["pid"], r["msg"]["segments"][0]["text"]) for r in msgs if r["msg"].get("type") == "turn"]
    hellos = [r["pid"] for r in msgs if r["msg"].get("type") == "hello"]
    rec.note(f"turns: {turns}; child pids with hello: {hellos}")
    with sandbox.db() as db:
        pays = db.execute("SELECT count(*) FROM requests WHERE intent='pay'").fetchone()[0]
    assert len(set(hellos)) == 2, "the child was not restarted"
    assert [t for _, t in turns] == ["pay rahul 0.01 first", "hello second"], turns
    assert pays == 0
    rec.blocked_by = None
