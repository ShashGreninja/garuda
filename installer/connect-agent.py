"""Register the bundled wallet MCP server in an agent's user settings."""

import argparse
import fcntl
import hashlib
import json
import os
import platform
import pwd
import shlex
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from pathlib import Path

APP = Path(__file__).resolve().parents[1]
LAUNCHER = "/usr/local/bin/wallet-mcp"
SERVER = "ef-wallet"
WALLETS = "PIPELINE_MCP_WALLETS"
TARGETS = {
    "claude": (".claude.json", ".claude/skills"),
    "codex": (".codex/config.toml", ".agents/skills"),
    "antigravity": (".gemini/config/mcp_config.json", ".gemini/config/skills"),
    "gemini": (".gemini/settings.json", ".gemini/skills"),
}
SKILL_OVERRIDES = {
    "antigravity": (".gemini/antigravity-cli/skills", ".gemini/skills"),
    "gemini": (".agents/skills",),
}
BEGIN = "# Garuda ef-wallet begin\n"
END = "# Garuda ef-wallet end\n"
LEGACY_SKILL_HASHES = {
    "9be90849323e0f6e484e741257aac4b8986468c1c9e2dfeba82a22bc1b47ee4a",
    "237196e309e1a279960d91486a854dd2aa89311216a9813e80191bce775cb0fc",
}
BINARIES = {"claude": "claude", "codex": "codex", "antigravity": "agy", "gemini": "gemini"}
VENDOR_INSTALLERS = {
    "claude": ("https://claude.ai/install.sh", "/bin/bash"),
    "codex": ("https://chatgpt.com/codex/install.sh", "/bin/sh"),
    "antigravity": ("https://antigravity.google/cli/install.sh", "/bin/bash"),
}
GEMINI_COMMAND = b"""description = "Send a request to your Garuda wallet"
prompt = "Activate the garuda skill and use ef-wallet to handle this wallet request: {{args}}"
"""


def download(url, target):
    if curl := shutil.which("curl"):
        command = [curl, "-fsSL", "--max-time", "120", "-o", str(target), url]
    elif wget := shutil.which("wget"):
        command = [wget, "-q", "-T", "120", "-t", "1", "-O", str(target), url]
    else:
        raise ValueError("install curl or wget before installing the coding client")
    subprocess.run(command, stdin=subprocess.DEVNULL, check=True)


def install_gemini(home, path):
    # Keep Gemini's runtime local to its launcher so existing Node projects keep their runtime.
    arch = {"x86_64": "x64", "aarch64": "arm64", "arm64": "arm64"}.get(platform.machine())
    system = {"Linux": "linux", "Darwin": "darwin"}.get(platform.system())
    if not arch or not system:
        raise ValueError("install Gemini CLI and a supported Node.js runtime for this architecture")
    base = "https://nodejs.org/dist/latest-v24.x"
    data = home / ".local/share/garuda/gemini"
    data.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="node-", dir=data) as directory:
        work = Path(directory)
        checksums = work / "SHASUMS256.txt"
        download(f"{base}/SHASUMS256.txt", checksums)
        digest, filename = next(
            (line.split() for line in checksums.read_text().splitlines()
             if line.endswith(f"-{system}-{arch}.tar.xz")), ("", "")
        )
        if not filename or Path(filename).name != filename:
            raise ValueError("Node.js did not publish a checksum for this architecture")
        runtime = data / filename.removesuffix(".tar.xz")
        if not (runtime / "bin/npm").is_file():
            archive = work / filename
            download(f"{base}/{filename}", archive)
            with archive.open("rb") as stream:
                if hashlib.file_digest(stream, "sha256").hexdigest() != digest:
                    raise ValueError("Node.js archive does not match its published checksum")
            with tarfile.open(archive) as tar:
                tar.extractall(work, filter="data")
            (work / runtime.name).rename(runtime)
        env = dict(os.environ, PATH=f"{runtime / 'bin'}{os.pathsep}{path}")
        subprocess.run(
            [str(runtime / "bin/npm"), "install", "--global", "--prefix", str(data),
             "--no-audit", "--no-fund", "@google/gemini-cli"],
            env=env, stdin=subprocess.DEVNULL, check=True,
        )
    launcher = home / ".local/bin/gemini"
    launcher.parent.mkdir(parents=True, exist_ok=True)
    with launcher.open("x") as handle:
        handle.write(f"#!/bin/sh\nPATH={shlex.quote(str(runtime / 'bin'))}:$PATH\n"
                     f'export PATH\nexec {shlex.quote(str(data / "bin/gemini"))} "$@"\n')
        os.fchmod(handle.fileno(), 0o755)


def ensure_client(home, agent):
    path = os.pathsep.join([str(home / ".local/bin"), os.environ.get("PATH", "")])
    name = BINARIES[agent]
    binary = shutil.which(name, path=path)
    if binary:
        return Path(binary)

    print(f"Installing {name} for the wallet owner.", flush=True)
    if agent == "gemini":
        install_gemini(home, path)
    else:
        url, shell = VENDOR_INSTALLERS[agent]
        with tempfile.TemporaryDirectory(prefix="garuda-agent-") as directory:
            installer = Path(directory) / "install.sh"
            download(url, installer)
            subprocess.run([shell, str(installer)], stdin=subprocess.DEVNULL,
                           start_new_session=True, check=True)
    binary = shutil.which(name, path=path)
    if not binary:
        raise ValueError(f"the installer did not put {name} on the path")
    return Path(binary)


def read(path):
    if path.is_symlink() or (path.exists() and not path.is_file()):
        raise ValueError(f"{path} must be a regular file")
    return path.read_bytes() if path.exists() else None


def save(path, before, after, *, backup=False, windows=False):
    if before == after:
        return False
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    if read(path) != before:
        raise ValueError(f"{path} changed during setup. Try again.")
    mode = stat.S_IMODE(path.stat().st_mode) if before is not None else 0o600
    if backup and before is not None:
        with tempfile.NamedTemporaryFile(
            dir=path.parent, prefix=path.name + ".garuda-", suffix=".bak", delete=False
        ) as copy:
            copy.write(before)
        print(f"Backup: {copy.name}")
    if after is None:
        path.unlink()
    else:
        with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as dest:
            staged = Path(dest.name)
            try:
                dest.write(after)
                dest.flush()
                # Windows profile files inherit NTFS permissions from their directory.
                if not windows:
                    os.fchmod(dest.fileno(), mode)
                staged.replace(path)
            finally:
                staged.unlink(missing_ok=True)
    return True


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("agent settings contain duplicate JSON keys")
        result[key] = value
    return result


def json_settings(raw, agent, wallet, remove, distro=None):
    config = json.loads(raw, object_pairs_hook=unique_object) if raw and raw.strip() else {}
    if not isinstance(config, dict) or not isinstance(config.get("mcpServers", {}), dict):
        raise ValueError("expected an object for settings and for mcpServers")
    servers = config.get("mcpServers", {})
    def entry_for(wallet_name):
        result = {"command": LAUNCHER, "env": {WALLETS: wallet_name}}
        if distro:
            owner = pwd.getpwuid(os.getuid())
            result = {
                "command": "wsl.exe",
                "args": ["-d", distro, "-u", owner.pw_name, "--cd", owner.pw_dir, "--exec", LAUNCHER],
                "env": {WALLETS: wallet_name, "WSLENV": WALLETS},
            }
        if agent == "claude":
            result["type"] = "stdio"
        return result

    entry = entry_for(wallet)

    if SERVER in servers:
        previous = servers[SERVER]
        old_wallet = previous.get("env", {}).get(WALLETS) if (
            isinstance(previous, dict) and isinstance(previous.get("env"), dict)
        ) else None
        if not isinstance(old_wallet, str) or previous != entry_for(old_wallet):
            raise ValueError("ef-wallet already has a different configuration")
        if remove:
            del servers[SERVER]
        elif previous == entry:
            return raw
        else:
            servers[SERVER] = entry
    elif remove:
        return raw
    else:
        config.setdefault("mcpServers", {})[SERVER] = entry
    return (json.dumps(config, ensure_ascii=False, indent=2, allow_nan=False) + "\n").encode()


def codex_settings(raw, wallet, remove):
    config = (raw or b"").decode()
    parsed = tomllib.loads(config)
    servers = parsed.get("mcp_servers", {})
    if not isinstance(servers, dict):
        raise ValueError("expected a table for mcp_servers")

    has_block = BEGIN in config or END in config
    if has_block:
        if config.count(BEGIN) != 1 or config.count(END) != 1:
            raise ValueError("the ef-wallet markers are incomplete or repeated")
        before, _, rest = config.partition(BEGIN)
        block, sep, after = rest.partition(END)
        if not sep:
            raise ValueError("the ef-wallet markers are out of order")
        entry = servers.get(SERVER)
        env = entry.get("env") if isinstance(entry, dict) else None
        if (
            not isinstance(env, dict)
            or not isinstance(env.get(WALLETS), str)
            or entry != {"command": LAUNCHER, "env": {WALLETS: env[WALLETS]}}
            or block != codex_block(env[WALLETS])
        ):
            raise ValueError("the Garuda MCP block has local edits")
        if remove:
            result = before + after
        elif env[WALLETS] == wallet:
            return raw
        else:
            result = before + BEGIN + codex_block(wallet) + END + after
    elif SERVER in servers:
        raise ValueError("ef-wallet already has a different configuration")
    elif remove:
        return raw
    else:
        separator = "\n" if config and not config.endswith("\n") else ""
        result = config + separator + BEGIN + codex_block(wallet) + END
    expected = dict(servers)
    if remove:
        del expected[SERVER]
    else:
        expected[SERVER] = {"command": LAUNCHER, "env": {WALLETS: wallet}}
    actual = tomllib.loads(result)
    if actual.pop("mcp_servers", {}) != expected or actual != {
        k: v for k, v in parsed.items() if k != "mcp_servers"
    }:
        raise ValueError("the Codex settings could not be updated without changing other entries")
    return result.encode()


def codex_block(wallet):
    return (
        f'[mcp_servers.{SERVER}]\ncommand = "{LAUNCHER}"\n'
        f'[mcp_servers.{SERVER}.env]\n{WALLETS} = {json.dumps(wallet, ensure_ascii=False)}\n'
    )


def configure(home, agent, wallet, remove, distro=None):
    config_name, skill_dir = TARGETS[agent]
    config = home / config_name
    skill = home / skill_dir / "garuda" / "SKILL.md"
    bundled = (APP / "agent-skill/garuda/SKILL.md").read_bytes()

    # Serialize installer invocations for this account. The agent can still edit its own files.
    lock_dir = (Path.home() if distro else home) / ".cache/garuda"
    lock_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
    with (lock_dir / "agent-config.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        before = read(config)
        old_skill = read(skill)
        if (old_skill is not None and old_skill != bundled
                and hashlib.sha256(old_skill).hexdigest() not in LEGACY_SKILL_HASHES):
            raise ValueError(f"{skill} has local edits")
        if agent == "codex":
            after = codex_settings(before, wallet, remove)
        else:
            after = json_settings(before, agent, wallet, remove, distro)

        files = [(skill, old_skill, None if remove else bundled)]
        if not remove:
            for folder in SKILL_OVERRIDES.get(agent, ()):
                shadow = home / folder / "garuda/SKILL.md"
                current = read(shadow)
                if current is None or current == bundled:
                    continue
                if hashlib.sha256(current).hexdigest() not in LEGACY_SKILL_HASHES:
                    raise ValueError(f"{shadow} would shadow the Garuda skill in {agent}")
                files.append((shadow, current, bundled))
        if agent == "gemini":
            command = home / ".gemini/commands/garuda.toml"
            old_command = read(command)
            if old_command not in (None, GEMINI_COMMAND):
                if not remove:
                    raise ValueError(f"{command} already defines a custom /garuda command")
            else:
                files.append((command, old_command, None if remove else GEMINI_COMMAND))
        changes = []
        try:
            for path, old, new in files:
                if save(path, old, new, windows=bool(distro)):
                    changes.append((path, old, new))
            if save(config, before, after, backup=True, windows=bool(distro)):
                print(f"Updated {config}")
        except (ValueError, OSError):
            for path, old, new in reversed(changes):
                save(path, new, old, windows=bool(distro))
            raise
        for path, _, _ in changes:
            print(f"{'Removed' if remove else 'Installed'} {path}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("agent", choices=TARGETS)
    parser.add_argument("--wallet")
    parser.add_argument("--remove", action="store_true")
    parser.add_argument("--no-instructions", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--install-codex", action="store_true",
                        help="install the Codex CLI for this user if missing")
    parser.add_argument("--install-client", action="store_true",
                        help="install the selected client for this user if missing")
    parser.add_argument("--windows-profile", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--wsl-distro", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if os.geteuid() == 0:
        parser.error("run this command as the wallet owner")
    if bool(args.windows_profile) != bool(args.wsl_distro):
        parser.error("use --windows-profile and --wsl-distro together")
    if args.windows_profile and (args.agent == "codex" or args.install_client or args.install_codex):
        parser.error("Windows configuration expects an existing Windows client")
    if not args.remove and not args.wallet and not args.windows_profile:
        parser.error("--wallet is required when connecting an agent")
    if args.install_codex and (args.agent != "codex" or args.remove):
        parser.error("--install-codex is for connecting Codex")
    try:
        home = Path.home()
        wallet = args.wallet
        if args.windows_profile and not args.remove and not wallet:
            try:
                local = json.loads(read(home / TARGETS[args.agent][0]) or b"{}")
                wallet = local["mcpServers"][SERVER]["env"][WALLETS]
            except (KeyError, TypeError):
                raise ValueError("select this client in Garuda on WSL before connecting Windows") from None
        configure(args.windows_profile or home, args.agent, wallet, args.remove, args.wsl_distro)
        if not args.remove and (args.install_client or args.install_codex):
            with (home / ".cache/garuda/client-install.lock").open("a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                binary = ensure_client(home, args.agent)
            print(f"Start {args.agent} with: {shlex.quote(str(binary))}")
    except (ValueError, OSError, subprocess.CalledProcessError) as exc:
        # JSON and TOML error objects may echo the user's settings. Report only the file type.
        if isinstance(exc, (json.JSONDecodeError, tomllib.TOMLDecodeError, UnicodeError)):
            config_path = (args.windows_profile or home) / TARGETS[args.agent][0]
            parser.exit(1, f"Agent settings are invalid in {config_path}. Fix the file and retry.\n")
        parser.exit(1, f"{exc}\n")
    if not args.remove and not args.no_instructions:
        print("Restart your agent and use the garuda skill. Use wallet --agent to start the wallet manually.")
        if args.agent == "codex":
            print("In Codex, type $ and select garuda, then enter your wallet request.")
        command = [sys.executable, "-I", str(Path(__file__).resolve()), args.agent, "--remove"]
        if args.windows_profile:
            command.extend(["--windows-profile", str(args.windows_profile), "--wsl-distro", args.wsl_distro])
        print(f"To disconnect: {shlex.join(command)}")


if __name__ == "__main__":
    main()
