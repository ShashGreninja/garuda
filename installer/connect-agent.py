"""Register the bundled wallet MCP server in an agent's user settings."""

import argparse
import fcntl
import hashlib
import json
import os
import shlex
import shutil
import stat
import subprocess
import sys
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
BEGIN = "# Garuda ef-wallet begin\n"
END = "# Garuda ef-wallet end\n"
LEGACY_SKILL_HASHES = {
    "9be90849323e0f6e484e741257aac4b8986468c1c9e2dfeba82a22bc1b47ee4a",
}


def ensure_codex(home):
    path = f"{home / '.local/bin'}{os.pathsep}{os.environ.get('PATH', '')}"
    binary = shutil.which("codex", path=path)
    if binary:
        return Path(binary)

    print("Installing Codex CLI for the wallet owner.", flush=True)
    with tempfile.TemporaryDirectory(prefix="garuda-codex-") as directory:
        installer = Path(directory) / "install.sh"
        url = "https://chatgpt.com/codex/install.sh"
        if curl := shutil.which("curl"):
            download = [curl, "-fsSL", "--max-time", "30", "-o", str(installer), url]
        elif wget := shutil.which("wget"):
            download = [wget, "-q", "-T", "30", "-t", "1", "-O", str(installer), url]
        else:
            raise ValueError("install curl or wget before installing the Codex CLI")
        subprocess.run(download, stdin=subprocess.DEVNULL, check=True)
        subprocess.run(
            ["/bin/sh", str(installer)], stdin=subprocess.DEVNULL,
            start_new_session=True, check=True,
        )
    binary = shutil.which("codex", path=path)
    if not binary:
        raise ValueError("the Codex installer did not put codex on the path")
    return Path(binary)


def read(path):
    if path.is_symlink() or (path.exists() and not path.is_file()):
        raise ValueError(f"{path} must be a regular file")
    return path.read_bytes() if path.exists() else None


def save(path, before, after, *, backup=False):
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


def json_settings(raw, agent, wallet, remove):
    config = json.loads(raw, object_pairs_hook=unique_object) if raw is not None else {}
    if not isinstance(config, dict) or not isinstance(config.get("mcpServers", {}), dict):
        raise ValueError("expected an object for settings and for mcpServers")
    servers = config.get("mcpServers", {})
    entry = {"command": LAUNCHER, "env": {WALLETS: wallet}}
    if agent == "claude":
        entry["type"] = "stdio"

    if SERVER in servers:
        previous = servers[SERVER]
        old_wallet = previous.get("env", {}).get(WALLETS) if (
            isinstance(previous, dict) and isinstance(previous.get("env"), dict)
        ) else None
        if not isinstance(old_wallet, str) or previous != {
            **entry, "env": {WALLETS: old_wallet}
        }:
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


def configure(home, agent, wallet, remove):
    config_name, skill_dir = TARGETS[agent]
    config = home / config_name
    skill = home / skill_dir / "garuda" / "SKILL.md"
    bundled = (APP / "agent-skill/garuda/SKILL.md").read_bytes()

    # Serialize installer invocations for this account. The agent can still edit its own files.
    lock_dir = home / ".cache/garuda"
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
            after = json_settings(before, agent, wallet, remove)

        new_skill = None if remove else bundled
        skill_changed = save(skill, old_skill, new_skill)
        try:
            if save(config, before, after, backup=True):
                print(f"Updated {config}")
        except (ValueError, OSError):
            if skill_changed:
                save(skill, new_skill, old_skill)
            raise
        if skill_changed:
            print(f"{'Removed' if remove else 'Installed'} {skill}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("agent", choices=TARGETS)
    parser.add_argument("--wallet")
    parser.add_argument("--remove", action="store_true")
    parser.add_argument("--no-instructions", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--install-codex", action="store_true",
                        help="install the Codex CLI for this user if missing")
    args = parser.parse_args()
    if os.geteuid() == 0:
        parser.error("run this command as the wallet owner")
    if not args.remove and not args.wallet:
        parser.error("--wallet is required when connecting an agent")
    if args.install_codex and (args.agent != "codex" or args.remove):
        parser.error("--install-codex is for connecting Codex")
    try:
        configure(Path.home(), args.agent, args.wallet, args.remove)
        if args.install_codex:
            ensure_codex(Path.home())
    except (ValueError, OSError, subprocess.CalledProcessError) as exc:
        # JSON and TOML error objects may echo the user's settings. Report only the file type.
        if isinstance(exc, (json.JSONDecodeError, tomllib.TOMLDecodeError, UnicodeError)):
            parser.exit(1, "Agent settings are invalid. Fix the config file and try again.\n")
        parser.exit(1, f"{exc}\n")
    if not args.remove and not args.no_instructions:
        print("Restart your agent and use the garuda skill. Use wallet --agent to start the wallet manually.")
        if args.agent == "codex":
            print("In Codex, type $ and select garuda, then enter your wallet request.")
        command = shlex.join([sys.executable, "-I", str(Path(__file__).resolve()), args.agent, "--remove"])
        print(f"To disconnect: {command}")


if __name__ == "__main__":
    main()
