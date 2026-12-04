# Connecting an AI agent to the wallet on a real install (plan, not built yet)

Status: **planned**. Only the config templates in `agent-config/` exist. Nothing below is wired into the installer or the wallet yet, and none of it has been tested on a production install.

Related: `docs/pipeline/new/MCP.md` (the MCP server and the `/garuda` skill), pipeline D116 (the skill), `policy-engine/scripts/setup-engine-user.sh` (the installer).

## Why

Today an agent (Claude Code, Antigravity) is connected by hand, and the only written-up config is the Docker demo (`docker exec … ef-wallet …`). A real install needs a config that points at the installed pipeline, put in place for the user without surprising them.

## The decision

1. **Ship the configs as templates in the repo** (`agent-config/`), one per agent. Never write them into a user's machine without asking.
2. **The installer offers it, and asks first.** At the end of `setup-engine-user.sh`: "Connect an AI agent? [none/claude/antigravity/both]". The default is **none**.
3. **On demand later**, with a command (proposed: `wallet connect claude|antigravity` and `wallet disconnect …`), for users who skipped it at install time or add an agent later.

## The templates (`agent-config/`)

| File | Agent | Goes into |
|---|---|---|
| `antigravity.json` | Antigravity | `~/.gemini/config/mcp_config.json` (all workspaces) or `<workspace>/.agents/mcp_config.json` |
| `claude-code.json` | Claude Code | user scope, through `claude mcp add-json --scope user ef-wallet '<entry>'` (it writes `~/.claude.json`), or a project's `.mcp.json` |

Both start the MCP server from the installed pipeline: `/opt/ef-pipeline/venv/bin/python -I -m pipeline.mcp`. That interpreter and the code under `/opt/ef-pipeline/app` are put there by `setup-engine-user.sh` in `setgid` mode (`install_pipeline`); the MCP server ships inside the pipeline, it is not installed separately. In `dev` mode there is no `/opt/ef-pipeline`: the command is `uv run --directory <repo> python -I -m pipeline.mcp`.

No socket path is set: the wallet (`wallet --agent`) and the MCP server both default to `$XDG_RUNTIME_DIR/ef-wallet/agent.sock` (else `/tmp/ef-wallet-<uid>/agent.sock`). Set `PIPELINE_AGENT_SOCKET` in the entry's `env` only if the wallet is started with `--agent-socket`.

## Rules for whatever writes the config (installer or `wallet connect`)

- **Ask first.** Default no. Nothing touches an agent's config without the user's yes.
- **Merge, never overwrite.** Add or update only the `ef-wallet` entry; keep every other MCP server the user has.
- **Back up first** (`mcp_config.json.bak`) before changing a file, and refuse to touch a file that isn't valid JSON.
- **Idempotent.** Running it twice updates the entry; it never adds a duplicate.
- **As the user, never root.** The configs live in the user's home; the installer runs it with `sudo -u "$SUDO_USER"`.
- **Install the `/garuda` skill in the same step** (`agent-skill/garuda/` into `~/.claude/skills/` or `~/.gemini/config/skills/`), so one step sets up everything. The installer must then also copy `agent-skill/` and `agent-config/` into `/opt/ef-pipeline/app`.
- **Print what changed and how to undo it.** `disconnect` removes the entry and the skill, and keeps the backup.
- **Remind the user** that the wallet must be started with `wallet --agent` for agents to reach it.

## To do

- [ ] Installer: copy `agent-skill/` and `agent-config/` into `/opt/ef-pipeline/app`; add the "Connect an AI agent?" question (default none).
- [ ] `wallet connect|disconnect claude|antigravity` (or a `connect-agent.sh` script first), following the rules above.
- [ ] Tests: merge into an existing config, a second run changes nothing, invalid JSON is refused, disconnect restores the rest.
- [ ] Try the templates once on a real Linux `setgid` install with both agents, then update this note and `MCP.md`.
- [ ] Later: `/agent on|off` as a real switch, so `--agent` isn't needed to start (session-only, off by default, visible marker while on).
