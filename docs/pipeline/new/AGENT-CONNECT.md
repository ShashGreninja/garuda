# Connect a coding agent to the wallet

Garuda for Linux offers agent setup after the policy password, wallet registration, and any zkAPI setup. Choose **No** to finish or **Yes** to open the checklist. Move with the arrow keys, toggle any combination with Space, and press Enter to connect them. For each selection, Garuda installs the bundled `garuda` skill and registers the `ef-wallet` MCP server. The server uses `/usr/local/bin/wallet-mcp` and receives the wallet name through `PIPELINE_MCP_WALLETS`.

| Agent | User MCP settings | User skill directory |
|---|---|---|
| Claude Code | `~/.claude.json` | `~/.claude/skills/garuda/` |
| Codex | `~/.codex/config.toml` | `~/.agents/skills/garuda/` |
| Antigravity | `~/.gemini/config/mcp_config.json` | `~/.gemini/config/skills/garuda/` |
| Gemini CLI | `~/.gemini/settings.json` | `~/.gemini/skills/garuda/` |

Garuda runs the config helper as the wallet owner. Selecting Codex also installs the Linux Codex CLI with OpenAI's standalone installer if it is missing. Codex sign-in happens when the user opens the CLI. Garuda keeps other MCP servers and settings and backs up an existing config before changing it. If a client's settings are invalid or its `ef-wallet` entry or skill conflicts, Garuda reports a retry command and continues with the other selections. Claude Code and the Google agents use JSON. Codex uses a marked TOML block so its other settings and comments stay intact.

## Verify a connection

1. Run `wallet --agent` as the wallet owner in a separate terminal. Complete any wallet onboarding prompts and keep this terminal open for agent requests and approvals.
2. Install the selected agent if needed, then open or restart it and sign in. Run the client as the wallet owner on the same Linux system. With WSL, start the client inside the same distro so it can reach the Linux launcher and socket.
3. Look for `ef-wallet` using the check for your client.

   | Agent | Check | Installation guide |
   |---|---|---|
   | Claude Code | `claude mcp list` | [Claude Code quickstart](https://code.claude.com/docs/en/quickstart) |
   | Codex | `codex mcp list` | [Codex CLI](https://developers.openai.com/codex/cli) |
   | Antigravity | **MCP Servers** in the app, or `/mcp` in the CLI | [Antigravity CLI setup](https://antigravity.google/docs/cli/tutorial) |
   | Gemini CLI | `gemini mcp list`, or `/mcp` in a Gemini session | [Gemini CLI installation](https://geminicli.com/docs/get-started/installation/) |

4. In Codex, type `$` to open the mention picker, select **garuda**, then add `check my wallet balance`. You can also ask the client to `Use Garuda to check my wallet balance`. Allow the agent when the wallet asks. The balance appears in the wallet.

The MCP server can also open the wallet in its own terminal when a desktop terminal is available. See [MCP](MCP.md) and the [agent socket protocol](../../AGENT-INBOX.md).

## Use the Windows desktop app with Garuda in WSL

Select Codex during the WSL install. From Windows PowerShell, run the bundle's desktop setup script with the WSL distro name:

```powershell
.\Connect-CodexDesktop.ps1 -Distribution Garuda-Verify
```

The script registers a Windows Codex MCP entry that launches `wallet-mcp` inside the selected distro, and copies the Garuda skill to the Windows user's skill directory. Open a new **local Codex** chat in the desktop app and select **garuda** from the `$` picker. Keep `wallet --agent` open in the WSL distro for approvals and results.

## Connect later or disconnect

To connect later or add another agent, run the installed helper as the wallet owner. Substitute `claude`, `codex`, `antigravity` or `gemini` and the wallet name.

```sh
/opt/ef-pipeline/venv/bin/python -I /opt/ef-pipeline/app/installer/connect-agent.py codex --wallet savings
```

The helper prints the files it changed, any backup location, and the disconnect command. Run it with `--remove` in place of `--wallet savings` to remove Garuda’s entry and skill while keeping other settings. Disconnect before uninstalling Garuda to use the packaged helper.

The installer uses the default config locations. If you moved your agent config elsewhere or use project scope, register `/usr/local/bin/wallet-mcp` manually and copy `/opt/ef-pipeline/app/agent-skill/garuda/` to the agent’s skill directory.
