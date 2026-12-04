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
