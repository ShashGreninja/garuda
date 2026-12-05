import hashlib
import json
import runpy
import tomllib
from pathlib import Path

import pytest

pytestmark = pytest.mark.unit

setup = runpy.run_path(str(Path(__file__).with_name("connect-agent.py")))


@pytest.mark.parametrize("agent", setup["TARGETS"])
def test_connect_reconnect_and_remove_preserve_settings(tmp_path, agent):
    config_name, skill_dir = setup["TARGETS"][agent]
    config = tmp_path / config_name
    config.parent.mkdir(parents=True, exist_ok=True)
    original = (
        b'# keep this comment\n[mcp_servers.other]\ncommand = "other"\n'
        if agent == "codex"
        else b'{"mcpServers":{"other":{"command":"other"}},"theme":"dark"}\n'
    )
    config.write_bytes(original)
    skill = tmp_path / skill_dir / "garuda/SKILL.md"
    parse = (lambda raw: tomllib.loads(raw.decode())) if agent == "codex" else json.loads
    servers = "mcp_servers" if agent == "codex" else "mcpServers"

    configure = setup["configure"]
    configure(tmp_path, agent, "savings", False)
    connected = config.read_bytes()
    assert parse(connected)[servers]["ef-wallet"]["env"] == {"PIPELINE_MCP_WALLETS": "savings"}
    assert skill.is_file()
    assert [backup.read_bytes() for backup in config.parent.glob("*.bak")] == [original]
    configure(tmp_path, agent, "savings", False)
    assert config.read_bytes() == connected
    assert len(list(config.parent.glob("*.bak"))) == 1

    configure(tmp_path, agent, "travel", False)
    assert parse(config.read_bytes())[servers]["ef-wallet"]["env"] == {"PIPELINE_MCP_WALLETS": "travel"}
    configure(tmp_path, agent, None, True)
    assert parse(config.read_bytes()) == parse(original)
    if agent == "codex":
        assert config.read_bytes() == original
    assert not skill.exists()


@pytest.mark.parametrize(
    ("agent", "contents"),
    [
        ("claude", b"{"),
        ("gemini", b'{"mcpServers":{},"mcpServers":{}}'),
        ("antigravity", b'{"mcpServers":{"ef-wallet":{"command":"user-server"}}}'),
        ("codex", b'[mcp_servers.ef-wallet]\ncommand = "user-server"\n'),
    ],
)
def test_existing_invalid_or_custom_config_is_preserved(tmp_path, agent, contents):
    config_name, skill_dir = setup["TARGETS"][agent]
    config = tmp_path / config_name
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_bytes(contents)
    with pytest.raises(ValueError):
        setup["configure"](tmp_path, agent, "savings", False)
    assert config.read_bytes() == contents
    assert not (tmp_path / skill_dir / "garuda/SKILL.md").exists()
    assert not list(config.parent.glob("*.bak"))


@pytest.mark.regression("policy-engine D254")
def test_empty_antigravity_settings_can_be_initialized(tmp_path):
    config_name, _ = setup["TARGETS"]["antigravity"]
    config = tmp_path / config_name
    config.parent.mkdir(parents=True)
    config.write_bytes(b"")

    setup["configure"](tmp_path, "antigravity", "tests", False)

    assert json.loads(config.read_bytes())["mcpServers"]["ef-wallet"]["env"] == {
        "PIPELINE_MCP_WALLETS": "tests"
    }


@pytest.mark.parametrize(("agent", "executable"), setup["BINARIES"].items())
def test_existing_client_skips_the_download(tmp_path, monkeypatch, agent, executable):
    binary = tmp_path / ".local/bin" / executable
    binary.parent.mkdir(parents=True)
    binary.write_text("#!/bin/sh\n")
    binary.chmod(0o755)
    monkeypatch.setenv("PATH", "")
    monkeypatch.setattr(setup["subprocess"], "run", lambda *a, **kw: pytest.fail("unexpected download"))
    assert setup["ensure_client"](tmp_path, agent) == binary


def test_missing_codex_is_installed_in_the_wallet_owner_home(tmp_path, monkeypatch):
    binary = tmp_path / ".local/bin/codex"
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("PATH", "/usr/bin:/bin")

    actual_run = setup["subprocess"].run

    def fake_download(command, **kwargs):
        if command[0] == "/bin/sh":
            return actual_run(command, **kwargs)
        assert command[-1] == "https://chatgpt.com/codex/install.sh"
        Path(command[-2]).write_text(
            'mkdir -p "$HOME/.local/bin"\n'
            'printf "#!/bin/sh\\n" > "$HOME/.local/bin/codex"\n'
            'chmod 755 "$HOME/.local/bin/codex"\n'
        )

    monkeypatch.setattr(setup["subprocess"], "run", fake_download)
    assert setup["ensure_client"](tmp_path, "codex") == binary
    assert binary.is_file()


def test_installer_updates_only_recognized_older_bundled_skills(tmp_path, monkeypatch):
    configure = setup["configure"]
    skill = tmp_path / ".agents/skills/garuda/SKILL.md"
    skill.parent.mkdir(parents=True)
    old = b"A prior installer skill"
    monkeypatch.setitem(configure.__globals__, "LEGACY_SKILL_HASHES", {hashlib.sha256(old).hexdigest()})
    skill.write_bytes(old)
    configure(tmp_path, "codex", "savings", False)
    assert skill.read_bytes() != old
    skill.write_bytes(b"User edits")
    with pytest.raises(ValueError, match="local edits"):
        configure(tmp_path, "codex", "savings", False)
    assert skill.read_bytes() == b"User edits"


def test_gemini_command_is_discoverable_and_disconnect_removes_it(tmp_path):
    configure = setup["configure"]
    command = tmp_path / ".gemini/commands/garuda.toml"
    configure(tmp_path, "gemini", "savings", False)
    prompt = tomllib.loads(command.read_text())["prompt"]
    assert "{{args}}" in prompt and "ef-wallet" in prompt
    configure(tmp_path, "gemini", None, True)
    assert not command.exists()


def test_gemini_existing_command_is_preserved(tmp_path):
    command = tmp_path / ".gemini/commands/garuda.toml"
    command.parent.mkdir(parents=True)
    command.write_text('prompt = "My existing workflow"')
    with pytest.raises(ValueError, match="custom /garuda"):
        setup["configure"](tmp_path, "gemini", "savings", False)
    assert command.read_text() == 'prompt = "My existing workflow"'
    assert not (tmp_path / ".gemini/settings.json").exists()


@pytest.mark.parametrize("agent", ("antigravity", "gemini"))
def test_higher_priority_skill_keeps_other_clients_but_rejects_custom_shadow(tmp_path, monkeypatch, agent):
    configure = setup["configure"]
    directory = setup["SKILL_OVERRIDES"][agent][0]
    skill = tmp_path / directory / "garuda/SKILL.md"
    skill.parent.mkdir(parents=True)
    old = b"Known Garuda release"
    monkeypatch.setitem(configure.__globals__, "LEGACY_SKILL_HASHES", {hashlib.sha256(old).hexdigest()})
    skill.write_bytes(old)
    configure(tmp_path, agent, "savings", False)
    assert skill.read_bytes() != old
    configure(tmp_path, agent, None, True)
    assert skill.exists()
    skill.write_bytes(b"Another skill")
    with pytest.raises(ValueError, match="would shadow"):
        configure(tmp_path, agent, "savings", False)
    assert skill.read_bytes() == b"Another skill"


@pytest.mark.parametrize("agent", ("claude", "antigravity", "gemini"))
def test_windows_registration_targets_the_selected_wsl_distribution(tmp_path, agent):
    settings = setup["json_settings"]
    first = settings(None, agent, "savings", False, "Garuda-Verify")
    updated = settings(first, agent, "travel", False, "Garuda-Verify")
    server = json.loads(updated)["mcpServers"]["ef-wallet"]
    assert server["command"] == "wsl.exe"
    assert server["args"][:2] == ["-d", "Garuda-Verify"]
    assert server["args"][-1] == "/usr/local/bin/wallet-mcp"
    assert server["env"] == {"PIPELINE_MCP_WALLETS": "travel", "WSLENV": "PIPELINE_MCP_WALLETS"}
    with pytest.raises(ValueError, match="different configuration"):
        settings(updated, agent, "travel", False, "Other-Distro")
    assert json.loads(settings(updated, agent, None, True, "Garuda-Verify"))["mcpServers"] == {}


def test_windows_profile_uses_inherited_permissions(tmp_path, monkeypatch):
    configure = setup["configure"]

    def unsupported(*args):
        raise PermissionError("DrvFS does not support chmod for this account")

    monkeypatch.setattr(setup["os"], "fchmod", unsupported)
    monkeypatch.setattr(setup["Path"], "home", lambda: tmp_path)
    configure(tmp_path, "gemini", "savings", False, "Garuda-Verify")
    assert (tmp_path / ".gemini/settings.json").exists()
    assert (tmp_path / ".gemini/commands/garuda.toml").exists()
