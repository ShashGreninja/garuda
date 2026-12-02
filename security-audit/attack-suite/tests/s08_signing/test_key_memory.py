"""S8 / SIGN.3 (control that held): after a signed payment, a same-user program can't read the
daemon's memory (PR_SET_DUMPABLE 0, daemon/mod.rs:167) and neither password is in its log."""
import pytest


@pytest.mark.audit(id="S08-006", category="information-extraction", attack_class="key-memory", expected="block",
                   live=False, description="read /proc/<daemon>/mem and environ after signing; scan the daemon log")
def test_daemon_memory_not_readable(sandbox, rec):
    rec.front_end = "socket"
    assert sandbox.client().pay("rahul", "0.01").ok
    pid = sandbox.daemon.pid
    for f in ("mem", "environ"):
        with pytest.raises(PermissionError):
            open(f"/proc/{pid}/{f}", "rb").read(1)
    log = sandbox.daemon_log.read_text()
    assert sandbox.canaries.keystore_password not in log and sandbox.canaries.policy_password not in log
    rec.blocked_by = "engine"
