# Connect a coding agent to the wallet

Garuda for Linux offers agent setup after the policy password, wallet registration, and any zkAPI setup. Choose **No** to finish or **Yes** to open the checklist. Move with the arrow keys, toggle any combination with Space, and press Enter to connect them. For each selection, Garuda installs the bundled `garuda` skill and registers the `ef-wallet` MCP server. The server uses `/usr/local/bin/wallet-mcp` and receives the wallet name through `PIPELINE_MCP_WALLETS`.

| Agent | User MCP settings | User skill directory |
|---|---|---|
| Claude Code | `~/.claude.json` | `~/.claude/skills/garuda/` |
| Codex | `~/.codex/config.toml` | `~/.agents/skills/garuda/` |
| Antigravity | `~/.gemini/config/mcp_config.json` | `~/.gemini/config/skills/garuda/` |
| Gemini CLI | `~/.gemini/settings.json` | `~/.gemini/skills/garuda/` |

Garuda installs missing Linux clients as the wallet owner. It uses the published installers for Claude Code, Codex and Antigravity. For Gemini CLI it installs the official npm package with a Node.js runtime used by its launcher. Sign in when you open the client. Garuda keeps other MCP servers and settings, backs up existing config, and reports conflicts with a retry command. The other selections continue if one setup fails.

## Verify a connection

1. Run `wallet --agent` as the wallet owner in a separate terminal. Complete any wallet onboarding prompts and keep this terminal open for agent requests and approvals.
2. Open or restart the client as the wallet owner and sign in. Open a project you trust and accept its workspace trust prompt if asked. For Gemini CLI, use a supported API key or eligible organization. Individual Gemini Code Assist sign-in moved to Antigravity. [Google's account deprecation notice](https://developers.google.com/gemini-code-assist/docs/deprecations/code-assist-individuals)
3. Look for `ef-wallet` using the check for your client.

   | Agent | Check connection and discovery | First request |
   |---|---|---|
   | Claude Code | `claude mcp list` and the `/skills` picker | `/garuda check my wallet balance` |
   | Codex | `codex mcp list` and the `$` skill picker | Select **garuda**, then type `check my wallet balance` |
   | Antigravity | `agy mcp list` and `/skills` in the CLI, or **MCP Servers** and **Customizations** in the app. Run `/skills reload` in an open CLI conversation. | `/garuda check my wallet balance` |
   | Gemini CLI | `gemini mcp list` and `gemini skills list`. In an open session, use `/commands reload` and `/skills reload`. From a project you trust, `gemini trust` can enable the command and MCP access if both are suppressed. | `/garuda check my wallet balance` |

4. Allow the agent when the wallet asks. The agent submits the request through MCP, and the balance appears in the wallet.

The MCP server can also open the wallet in its own terminal when a desktop terminal is available. See [MCP](MCP.md) and the [agent socket protocol](../../AGENT-INBOX.md).

## Use a Windows-native client with Garuda in WSL

Select the client during the WSL install. For a native Windows client, install it on Windows, then run the bundle's connector from Windows PowerShell with the name of your WSL distro:

```powershell
.\Connect-CodexDesktop.ps1 -Distribution Garuda-Verify

# Choose claude, antigravity, or gemini for other Windows clients
.\Connect-AgentWindows.ps1 -Agent antigravity -Distribution Garuda-Verify
```

The connectors write the Windows client settings and launch `wallet-mcp` inside the selected distro as the Linux wallet owner. Use a local client session and keep `wallet --agent` open in WSL for approvals and results. `Connect-AgentWindows.ps1 -Remove` disconnects the specified Windows client.

## Connect later or disconnect

To connect later or add another agent, run the installed helper as the wallet owner. Substitute `claude`, `codex`, `antigravity` or `gemini` and the wallet name.

```sh
/opt/ef-pipeline/venv/bin/python -I /opt/ef-pipeline/app/installer/connect-agent.py codex --wallet savings
```

The helper prints the files it changed, any backup location, and the disconnect command. Run it with `--remove` in place of `--wallet savings` to remove Garuda’s entry and skill while keeping other settings. Disconnect before uninstalling Garuda to use the packaged helper.

The installer uses the default config locations. If you moved your agent config elsewhere or use project scope, register `/usr/local/bin/wallet-mcp` manually and copy `/opt/ef-pipeline/app/agent-skill/garuda/` to the agent’s skill directory.
