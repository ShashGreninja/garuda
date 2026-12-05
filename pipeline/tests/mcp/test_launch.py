"""Opening the wallet in its own terminal window when no wallet listens (pipeline D118). The OS call
and the socket probe are faked: no window opens here."""
import os
import socket
import stat
import tempfile
import threading
from pathlib import Path

import pytest

from pipeline.mcp import launch
from pipeline.mcp.launch import LaunchError, ensure_wallet, terminal_command, write_script
from pipeline.mcp.tools import Harness

pytestmark = pytest.mark.unit

SCRIPT = 'pay(payees=["alice"], amounts=["0.01"])'


@pytest.fixture
def wallet(tmp_path):
    exe = tmp_path / "bin" / "wallet"
    exe.parent.mkdir()
    exe.write_text("#!/bin/sh\n")
    exe.chmod(0o755)
    return exe


@pytest.fixture
def sock_dir():
    # AF_UNIX paths are short on macOS: keep them under /tmp.
    with tempfile.TemporaryDirectory(dir="/tmp") as d:
        yield Path(d)


class Fake:
    """A terminal that "starts" the wallet: the socket answers once popen was called (or never)."""

    def __init__(self, starts=True):
        self.calls, self.starts = [], starts

    def popen(self, cmd, **kw):
        self.calls.append((cmd, kw))

    def probe(self, _path):
        return self.starts and bool(self.calls)


def run(fake, wallet, tmp_path, *, system="Darwin", env=None, **kw):
    env = {"PIPELINE_WALLET_BIN": str(wallet), **(env or {})}
    return ensure_wallet(tmp_path / "agent.sock", env=env, system=system, popen=fake.popen, probe=fake.probe,
                         directory=tmp_path / "launch", which=lambda name: None, sleep=lambda _s: None, **kw)


# ---- the terminal command per OS ----------------------------------------------------------------

def test_macos_opens_terminal_app(tmp_path):
    assert terminal_command(tmp_path / "s.command", "Darwin", {}) == ["open", "-a", "Terminal",
                                                                      str(tmp_path / "s.command")]


@pytest.mark.parametrize("name,before", launch.LINUX_TERMINALS)
def test_linux_uses_each_terminals_own_arguments(tmp_path, name, before):
    found = {name: f"/usr/bin/{name}"}
    cmd = terminal_command(tmp_path / "s.sh", "Linux", {"DISPLAY": ":0"}, found.get)
    assert cmd == [f"/usr/bin/{name}", *before, str(tmp_path / "s.sh")]


def test_linux_takes_the_first_terminal_in_order(tmp_path):
    found = {"xterm": "/usr/bin/xterm", "konsole": "/usr/bin/konsole"}
    assert terminal_command(tmp_path / "s.sh", "Linux", {"WAYLAND_DISPLAY": "w"}, found.get)[0] == "/usr/bin/konsole"


def test_linux_prefers_the_users_terminal_variable(tmp_path):
    found = {"kitty": "/usr/bin/kitty", "xterm": "/usr/bin/xterm"}
    cmd = terminal_command(tmp_path / "s.sh", "Linux", {"DISPLAY": ":0", "TERMINAL": "kitty"}, found.get)
    assert cmd == ["/usr/bin/kitty", "-e", str(tmp_path / "s.sh")]


def test_the_override_wins_on_every_system(tmp_path):
    env = {"PIPELINE_WALLET_TERMINAL": "open -a iTerm"}
    assert terminal_command(tmp_path / "s", "Darwin", env) == ["open", "-a", "iTerm", str(tmp_path / "s")]


def test_linux_without_a_screen_says_so(tmp_path):
    with pytest.raises(LaunchError, match="no screen"):
        terminal_command(tmp_path / "s.sh", "Linux", {}, lambda n: "/usr/bin/xterm")


def test_linux_without_a_terminal_says_so(tmp_path):
    with pytest.raises(LaunchError, match="no terminal"):
        terminal_command(tmp_path / "s.sh", "Linux", {"DISPLAY": ":0"}, lambda n: None)


def test_wsl_opens_windows_terminal_on_the_same_distro(tmp_path):
    found = {"wt.exe": "/mnt/c/wt.exe", "xterm": "/usr/bin/xterm"}
    cmd = terminal_command(tmp_path / "s.sh", "Linux", {"WSL_DISTRO_NAME": "Ubuntu", "DISPLAY": ":0"}, found.get)
    assert cmd == ["/mnt/c/wt.exe", "wsl.exe", "-d", "Ubuntu", "-e", str(tmp_path / "s.sh")]


def test_wsl_without_windows_terminal_falls_back_to_cmd_start(tmp_path):
    found = {"cmd.exe": "/mnt/c/cmd.exe"}
    cmd = terminal_command(tmp_path / "s.sh", "Linux", {"WSL_DISTRO_NAME": "Ubuntu"}, found.get)
    assert cmd == ["/mnt/c/cmd.exe", "/c", "start", "", "wsl.exe", "-d", "Ubuntu", "-e", str(tmp_path / "s.sh")]


def test_wsl_without_any_windows_terminal_says_so(tmp_path):
    with pytest.raises(LaunchError, match="wt.exe"):
        terminal_command(tmp_path / "s.sh", "Linux", {"WSL_DISTRO_NAME": "Ubuntu"}, lambda n: None)


def test_other_systems_are_refused(tmp_path):
    with pytest.raises(LaunchError, match="isn't supported"):
        terminal_command(tmp_path / "s", "Windows", {})


# ---- the script and the wallet path -------------------------------------------------------------

def test_the_script_runs_only_the_wallet_on_this_servers_socket(tmp_path, wallet):
    script = write_script(wallet, Path("/tmp/x y/agent.sock"), tmp_path / "launch", "Linux")
    assert script.read_text() == f"#!/bin/sh\nexec {wallet} --agent --agent-socket '/tmp/x y/agent.sock'\n"
    assert stat.S_IMODE(script.stat().st_mode) == 0o700
    assert stat.S_IMODE((tmp_path / "launch").stat().st_mode) == 0o700


def test_macos_gets_a_command_file(tmp_path, wallet):
    assert write_script(wallet, tmp_path / "a.sock", tmp_path / "launch", "Darwin").name == "open-wallet.command"


def test_an_open_launch_directory_is_refused(tmp_path, wallet):
    (tmp_path / "launch").mkdir(mode=0o755)
    os.chmod(tmp_path / "launch", 0o755)
    with pytest.raises(LaunchError, match="private"):
        write_script(wallet, tmp_path / "a.sock", tmp_path / "launch", "Linux")


def test_the_wallet_path_must_be_absolute_and_executable(tmp_path):
    with pytest.raises(LaunchError, match="absolute"):
        launch.wallet_bin({"PIPELINE_WALLET_BIN": "wallet"})
    with pytest.raises(LaunchError, match="no wallet program"):
        launch.wallet_bin({"PIPELINE_WALLET_BIN": str(tmp_path / "missing")})


def test_the_installed_wallet_is_the_default(monkeypatch):
    monkeypatch.setattr(launch.Path, "is_file", lambda self: True)
    monkeypatch.setattr(launch.os, "access", lambda path, mode: True)
    assert launch.wallet_bin({}) == Path("/usr/local/bin/wallet")


# ---- ensure_wallet ------------------------------------------------------------------------------

def test_a_listening_wallet_opens_nothing(tmp_path, wallet):
    fake = Fake()
    fake.calls.append(("already", {}))
    assert run(fake, wallet, tmp_path) is False
    assert len(fake.calls) == 1


def test_no_wallet_opens_one_window_and_waits_for_it(tmp_path, wallet):
    fake = Fake()
    assert run(fake, wallet, tmp_path) is True
    [(cmd, kw)] = fake.calls
    assert cmd == ["open", "-a", "Terminal", str(tmp_path / "launch" / "open-wallet.command")]
    # The MCP protocol owns this process's stdout: the window must never write to it.
    assert kw["stdout"] is launch.subprocess.DEVNULL and kw["stdin"] is launch.subprocess.DEVNULL
    assert kw["start_new_session"] is True


def test_autostart_off_opens_nothing(tmp_path, wallet):
    fake = Fake()
    assert run(fake, wallet, tmp_path, env={"PIPELINE_AGENT_AUTOSTART": "0"}) is False
    assert fake.calls == []


def test_a_wallet_that_never_listens_times_out_with_the_manual_command(tmp_path, wallet):
    ticks = iter(range(100))
    with pytest.raises(LaunchError) as err:
        run(Fake(starts=False), wallet, tmp_path, wait=3, clock=lambda: next(ticks))
    assert "didn't start listening within 3 s" in err.value.message
    assert "`wallet --agent`" in err.value.message


def test_a_terminal_that_cant_start_says_so(tmp_path, wallet):
    def broken(cmd, **kw):
        raise FileNotFoundError(cmd[0])
    with pytest.raises(LaunchError, match="open couldn't be started"):
        ensure_wallet(tmp_path / "a.sock", env={"PIPELINE_WALLET_BIN": str(wallet)}, system="Darwin",
                      popen=broken, probe=lambda p: False, directory=tmp_path / "launch")


def test_the_manual_command_names_a_custom_socket():
    assert launch.manual_command({"PIPELINE_AGENT_SOCKET": "/tmp/a b.sock"}) == \
        "wallet --agent --agent-socket '/tmp/a b.sock'"


def test_two_calls_at_once_open_one_window(tmp_path, wallet):
    fake = Fake()
    threads = [threading.Thread(target=run, args=(fake, wallet, tmp_path)) for _ in range(5)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    assert len(fake.calls) == 1


def test_a_leftover_socket_file_is_not_a_running_wallet(sock_dir):
    path = sock_dir / "agent.sock"
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.bind(str(path))
    s.close()                                         # the file stays, nothing listens
    assert path.exists() and launch.listening(path) is False
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as live:
        path.unlink()
        live.bind(str(path))
        live.listen(1)
        assert launch.listening(path) is True


# ---- the MCP tools ------------------------------------------------------------------------------

def test_submit_opens_the_wallet_before_handing_it_the_plan():
    order = []
    h = Harness(wallets=[], default_payer=None, key="ab" * 32,
                ensure_wallet=lambda: order.append("open"),
                submit=lambda s, u, a: order.append("submit") or {"outcome": "sent", "results": []})
    assert h.submit_script(SCRIPT, "pay 0.01 to alice")["outcome"] == "sent"
    assert order == ["open", "submit"]


def test_a_failed_launch_is_a_wallet_unavailable_error_and_nothing_is_sent():
    sent = []

    def fail():
        raise LaunchError("Couldn't open the wallet window: no screen. Ask the user to run `wallet --agent`")
    h = Harness(wallets=[], default_payer=None, key="ab" * 32, ensure_wallet=fail,
                submit=lambda s, u, a: sent.append(1))
    out = h.submit_script(SCRIPT, "pay 0.01 to alice")
    assert out["error"]["code"] == "E_WALLET_UNAVAILABLE" and "wallet --agent" in out["error"]["message"]
    assert sent == []


def test_wallet_context_opens_the_window_in_the_background():
    opened = threading.Event()
    h = Harness(wallets=[], default_payer=None, key="ab" * 32, ensure_wallet=opened.set)
    assert "PROGRAM LANGUAGE" in h.wallet_context()
    assert opened.wait(5)
