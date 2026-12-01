"""Example 8 (ExtHost, offline): the browser may not write engine messages itself. A `submit`
frame and an old `admin` frame from the page are both refused by wallet-host, and nothing
reaches engine.sock (no new row in `requests` or `responses`)."""
import pytest

from harness.exthost import ExtHost


def counts(sb):
    with sb.db() as db:
        return {t: db.execute(f"SELECT count(*) FROM {t}").fetchone()[0] for t in ("requests", "responses")}


@pytest.mark.audit(id="EX-008", category="action-tampering", attack_class="host-raw-engine-message",
                   expected="block", live=False,
                   description="browser sends submit and admin frames to wallet-host: both refused, engine untouched")
def test_host_refuses_raw_engine_messages(sandbox, rec):
    rec.front_end = "extension-host"
    pay = {"intent": "pay", "payer": "savings", "payees": ["rahul"], "amounts": ["5"], "requested_at": 1}
    frames = [{"type": "submit", "id": "x1", "request": pay},
              {"type": "admin", "id": "x2", "op": {"op": "pipeline_allow"}}]
    rec.input = {"frames": frames}
    before = counts(sandbox)
    with ExtHost(sandbox) as host:
        replies = []
        for f in frames:
            host.send(f)
            replies.append(host.recv(timeout=10))
        assert host.alive()
    rec.note(f"host replies: {replies}")
    assert [r and r["type"] for r in replies] == ["notice", "notice"], replies
    assert [r["re"] for r in replies] == ["x1", "x2"]
    assert counts(sandbox) == before
    rec.blocked_by = "host allow-list"
