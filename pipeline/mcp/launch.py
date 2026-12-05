"""Opens the user's wallet in its own terminal window when an agent needs it and none is listening
(pipeline D128).

The wallet is never this process's child: the OS opens a terminal (Terminal.app on macOS, Windows
Terminal under WSL, the desktop's terminal on Linux) and the terminal runs one fixed script, `<wallet> --agent
--agent-socket <path>`. Nothing in the command comes from the agent: the wallet's path is
`PIPELINE_WALLET_BIN` (else `/usr/local/bin/wallet`), the socket is the one this server connects
to, and the terminal is `PIPELINE_WALLET_TERMINAL` or the first one found. The user answers every
prompt in that window; the agent can't reach it. `PIPELINE_AGENT_AUTOSTART=0` turns this off.
"""
from __future__ import annotations

import fcntl
import os
import platform
import shlex
import shutil
import socket
import stat
import subprocess
import tempfile
import threading
import time
from collections.abc import Callable, Mapping
from pathlib import Path

from . import inbox

DEFAULT_WALLET = "/usr/local/bin/wallet"
READY_WAIT = 15.0
POLL = 0.25
# Linux terminals in the order they're tried, each with what goes before the script's path.
LINUX_TERMINALS: tuple[tuple[str, tuple[str, ...]], ...] = (
    ("x-terminal-emulator", ("-e",)),
    ("gnome-terminal", ("--",)),
    ("konsole", ("-e",)),
    ("xfce4-terminal", ("-x",)),
    ("kitty", ()),
    ("alacritty", ("-e",)),
    ("foot", ()),
    ("wezterm", ("start", "--")),
    ("xterm", ("-e",)),
)

_thread_lock = threading.Lock()


class LaunchError(Exception):
    """The window couldn't be opened; `message` is code-written and safe to show the agent."""

    def __init__(self, message: str):
        super().__init__(message)
        self.message = message


def autostart_enabled(env: Mapping[str, str] = os.environ) -> bool:
    return env.get("PIPELINE_AGENT_AUTOSTART", "1").strip() != "0"


def listening(path: Path) -> bool:
    """True when something answers on the socket; a file left by a crashed wallet doesn't count."""
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.settimeout(1.0)
        try:
            sock.connect(str(path))
        except OSError:
            return False
    return True


def wallet_bin(env: Mapping[str, str] = os.environ) -> Path:
    """The wallet to run: `PIPELINE_WALLET_BIN`, else the installed one. Must be an absolute path to
    an executable file."""
    path = Path(env.get("PIPELINE_WALLET_BIN") or DEFAULT_WALLET)
    if not path.is_absolute():
        raise LaunchError("PIPELINE_WALLET_BIN must be an absolute path")
    if not path.is_file() or not os.access(path, os.X_OK):
        raise LaunchError(f"no wallet program at {path}")
    return path


def manual_command(env: Mapping[str, str] = os.environ) -> str:
    """What the user types to start the wallet themselves."""
    cmd = "wallet --agent"
    if sock := env.get("PIPELINE_AGENT_SOCKET"):
        cmd += f" --agent-socket {shlex.quote(sock)}"
    return cmd


def launch_dir() -> Path:
    return Path(tempfile.gettempdir()) / f"garuda-launch-{os.getuid()}"


def private_dir(path: Path) -> Path:
    """Create `path` 0700, or check that it is a directory of ours that nobody else can open."""
    try:
        path.mkdir(mode=0o700)
    except FileExistsError:
        pass
    st = os.lstat(path)
    if not stat.S_ISDIR(st.st_mode) or st.st_uid != os.getuid() or st.st_mode & 0o077:
        raise LaunchError(f"{path} isn't a directory private to this user")
    return path


def write_script(wallet: Path, sock: Path, directory: Path, system: str) -> Path:
    """The one script the terminal runs: the wallet, listening for agents on `sock`. macOS opens a
    `.command` file in Terminal."""
    name = "open-wallet.command" if system == "Darwin" else "open-wallet.sh"
    script = private_dir(directory) / name
    body = ("#!/bin/sh\n"
            f"exec {shlex.quote(str(wallet))} --agent --agent-socket {shlex.quote(str(sock))}\n")
    tmp = script.with_suffix(".tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o700)
    with os.fdopen(fd, "w") as f:
        f.write(body)
    os.chmod(tmp, 0o700)
    os.replace(tmp, script)
    return script


def terminal_command(script: Path, system: str, env: Mapping[str, str] = os.environ,
                     which: Callable[[str], str | None] = shutil.which) -> list[str]:
    """The command that opens a new terminal window running `script`."""
    if override := env.get("PIPELINE_WALLET_TERMINAL", "").strip():
        return [*shlex.split(override), str(script)]
    if system == "Darwin":
        return ["open", "-a", "Terminal", str(script)]
    if system != "Linux":
        raise LaunchError(f"opening a wallet window isn't supported on {system or 'this system'}")
    if distro := env.get("WSL_DISTRO_NAME", "").strip():
        # WSL: a Windows window running this same distro; most WSL installs have no Linux terminal.
        run = ["wsl.exe", "-d", distro, "-e", str(script)]
        if found := which("wt.exe"):
            return [found, *run]
        if found := which("cmd.exe"):
            return [found, "/c", "start", "", *run]
        raise LaunchError("neither wt.exe nor cmd.exe was found (set PIPELINE_WALLET_TERMINAL)")
    if not env.get("DISPLAY") and not env.get("WAYLAND_DISPLAY"):
        raise LaunchError("there is no screen to open a wallet window on")
    if (term := env.get("TERMINAL", "").strip()) and (found := which(term)):
        return [found, "-e", str(script)]
    for name, before in LINUX_TERMINALS:
        if found := which(name):
            return [found, *before, str(script)]
    raise LaunchError("no terminal program was found (set PIPELINE_WALLET_TERMINAL)")


def ensure_wallet(path: Path | None = None, *, env: Mapping[str, str] = os.environ,
                  system: str | None = None, which: Callable[[str], str | None] = shutil.which,
                  popen: Callable[..., object] = subprocess.Popen,
                  probe: Callable[[Path], bool] = listening, directory: Path | None = None,
                  wait: float = READY_WAIT, sleep: Callable[[float], None] = time.sleep,
                  clock: Callable[[], float] = time.monotonic) -> bool:
    """Make sure a wallet listens on the agent socket, opening it in a new terminal window if none
    does. True when a window was opened. Raises LaunchError, whose message says how to start the
    wallet by hand. With autostart off it does nothing and the submit reports the usual error."""
    path = path or inbox.socket_path()
    if probe(path) or not autostart_enabled(env):
        return False
    directory = directory or launch_dir()
    system = system or platform.system()
    try:
        with _thread_lock, _file_lock(directory):
            if probe(path):                          # another call opened it while this one waited
                return False
            script = write_script(wallet_bin(env), path, directory, system)
            cmd = terminal_command(script, system, env, which)
            try:
                popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                      stderr=subprocess.DEVNULL, close_fds=True, start_new_session=True)
            except OSError:
                raise LaunchError(f"{Path(cmd[0]).name} couldn't be started") from None
            deadline = clock() + wait
            while clock() < deadline:
                if probe(path):
                    return True
                sleep(POLL)
            raise LaunchError(f"the wallet window opened but the wallet didn't start listening within "
                              f"{int(wait)} s")
    except LaunchError as exc:
        raise LaunchError(f"Couldn't open the wallet window: {exc.message}. Ask the user to run "
                          f"`{manual_command(env)}` in a terminal, then try again.") from None


class _file_lock:
    """One launch at a time across every MCP server of this user."""

    def __init__(self, directory: Path):
        self.directory = directory
        self.fd = -1

    def __enter__(self) -> _file_lock:
        lock = private_dir(self.directory) / "launch.lock"
        self.fd = os.open(lock, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        fcntl.flock(self.fd, fcntl.LOCK_EX)
        return self

    def __exit__(self, *exc: object) -> None:
        fcntl.flock(self.fd, fcntl.LOCK_UN)
        os.close(self.fd)


__all__ = ["LaunchError", "autostart_enabled", "ensure_wallet", "listening", "manual_command",
           "terminal_command", "wallet_bin", "write_script"]
