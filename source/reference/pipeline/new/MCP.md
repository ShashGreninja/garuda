# External agents over MCP (`pipeline/mcp/`, `orchestrator/agent.py`)

Decisions: pipeline D88, D89, D130, D131; policy engine D180, D201, D221, D222, D238. Garuda for Linux installs the `wallet-mcp` launcher. Status: live (merged into `the integration baseline`).

The user types a request into their own agent (Claude Code, Codex, Antigravity). The agent takes the P-LLM's place: it reads the language and catalog, writes the script, and hands it with the user's words to the user's running wallet. Everything after the planner is the same as a typed message.

```
you ── "send 0.01 eth to rahul" ──► agent (writes the script)
                                      │ MCP stdio
                                      ▼
                         python -I -m pipeline.mcp   submit_script(script, user_text)
                                      │ agent socket (reference/AGENT-INBOX.md)
                                      ▼
                         wallet --agent ── `agent` ──► pipeline child: ingest(user_text), interpreter, gate (normal mode)
                                      │                 (no P-LLM)
                                      ▼
                         act() ─► engine.sock: caps, Cedar, approval card (your password) ─► testnet
                                      │
agent ◄── {outcome, results: [{intent, code}]} ──┘
```

## Tools

| Tool | Does |
|---|---|
| `wallet_context` | How to use the server, the program language and rules (from the P-LLM's prompt), the catalog of the intents an agent may ask for (D130), the wallet names (`PIPELINE_MCP_WALLETS`) |
| `check_script(script)` | Secret scan and the interpreter's language check; nothing runs |
| `submit_script(script, user_text, new_request?)` | The same checks, then the agent socket on a background thread. Waits up to `PIPELINE_AGENT_WAIT` seconds (45, under the 60 s many MCP clients allow a tool call) for the outcome, then answers `pending` with a `ticket`. The same script and words while that plan is pending answer its ticket; the same again within ten minutes of an outcome of `sent`, `partial`, `denied` or `cancelled` answer that result with `repeat: true` and send nothing, unless `new_request` is true (D78) |
| `get_result(ticket)` | Waits up to `PIPELINE_AGENT_WAIT` seconds again for a pending plan's outcome; `E_UNKNOWN_TICKET` once a plan is forgotten (ten minutes after it ended, or beyond the newest 50). The socket itself gives up after `PIPELINE_AGENT_TIMEOUT` seconds (600) |

Tool calls run on their own threads, so `ping` and other calls are answered while one waits for the user.

## Opening the wallet window (`launch.py`, D128)

When no wallet answers on the agent socket, the server opens one in its own terminal window, so the user never has to start `wallet --agent` first. `wallet_context` starts this in the background (the window opens while the agent writes the script); `submit_script` waits for it on the plan's thread before handing the plan over.

| Step | What happens |
|---|---|
| Check | Connect to the socket (`inbox.socket_path()`). Something answers: nothing to do. A file left by a crashed wallet doesn't count |
| Lock | `flock` on `<tempdir>/garuda-launch-<uid>/launch.lock` (0700 directory), then check again: one window, however many calls or MCP servers ask at once |
| Script | `open-wallet.command` (macOS) or `open-wallet.sh` (Linux) in that directory, 0700: `exec <wallet> --agent --agent-socket <the socket this server uses>`. Nothing in it comes from the agent |
| Window | macOS: `open -a Terminal <script>` (no Automation permission needed, unlike `osascript`). WSL (`WSL_DISTRO_NAME` set): `wt.exe wsl.exe -d <distro> -e <script>`, else `cmd.exe /c start "" wsl.exe -d <distro> -e <script>`, so a Windows window runs the wallet in the same distro without a Linux terminal or WSLg. Linux: `$TERMINAL`, else the first of `x-terminal-emulator`, `gnome-terminal`, `konsole`, `xfce4-terminal`, `kitty`, `alacritty`, `foot`, `wezterm`, `xterm`; refused with no `DISPLAY` or `WAYLAND_DISPLAY`. The terminal starts in a new session with stdin, stdout and stderr on `/dev/null`, so it never touches the MCP stream |
| Wait | Up to 15 s for the socket to answer |
| Failure | `E_WALLET_UNAVAILABLE` with the reason and the command to run by hand (`wallet --agent`, plus `--agent-socket` when `PIPELINE_AGENT_SOCKET` is set) |

The wallet is the terminal's child, not this server's: closing the agent leaves it running, and the agent has no way to type into it. The user answers every prompt there (allowing the agent, the usual check, the approval card).

| Setting (the MCP server's environment, never from the agent) | Default |
|---|---|
| `PIPELINE_AGENT_AUTOSTART` | on; `0` turns it off (the Docker demo, or starting the wallet by hand) |
| `PIPELINE_WALLET_BIN` | `/usr/local/bin/wallet`, where `setup-engine-user.sh` installs it; must be an absolute path to an executable |
| `PIPELINE_WALLET_TERMINAL` | the system's terminal; a command the script's path is appended to, e.g. `open -a iTerm` or `kitty -e` |

## Garuda skill (D116)

`agent-skill/garuda/SKILL.md` defines the workflow. In Codex, choose **garuda** from the `$` mention picker. Use `/garuda` in Claude Code, Antigravity, and Gemini CLI after setup. The agent calls `wallet_context` once per chat, writes the script and sends `submit_script` with the user's wallet request verbatim; `submit_script` runs `check_script`'s checks first, so a separate check would only cost a model turn. The agent's catalog lists only what it may use: no document, web or condition tools (D130, D89). It calls `get_result` while the request is pending. The wallet checks the script against `user_text` and shows approvals and balances in its terminal.

Install (copy the folder; the MCP server must be added as `ef-wallet`, below):

| Agent | Folder |
|---|---|
| Claude Code | `~/.claude/skills/garuda/` (all projects) or `<project>/.claude/skills/garuda/` |
| Codex | `~/.agents/skills/garuda/` |
| Antigravity | `~/.gemini/config/skills/garuda/` (all workspaces) or `<workspace>/.agents/skills/garuda/` |

Agents that load MCP tools on demand (Antigravity: `call_mcp_tool` "not loaded in this session") can miss the tools on the first turn of a chat. The skill tells the agent to load the tool and retry before reporting the server as unreachable; an earlier version reported "not connected" at once, so the first `/garuda` of a chat failed and the second worked, which looked as if `/agent on` in the wallet had fixed it (`/agent on` only clears a pause, and agents start unpaused).

The server itself has no MCP prompts: they show in Claude Code only as `/mcp__<server>__<name>`, with each argument a separate field, which is not the one-line command wanted here.

## The server's identity (policy engine D180)

The server sends the wallet two things with every plan: its agent's name, from MCP `initialize` (`clientInfo.name`, cleaned to `[a-z0-9._-]{1,32}`; `PIPELINE_AGENT_NAME` overrides it), and a random key (`secrets.token_hex(32)`) made when the process starts. The key stays in the process's memory: it is never written to disk, never in a tool result and never shown to the agent's model. The first plan from a key the wallet hasn't seen this session asks the user in the wallet; restarting the agent (a new key) or the wallet (it forgets) asks again. Meta 101 of the released requests is `mcp:<name>` (pipeline D90).

## What the pipeline child does with `agent{script, user_text, agent_name}`

1. `check_script`: not empty, at most 8000 characters, no secret, the language check.
2. A web address in `user_text` refuses the plan (`E_PLAN_REJECTED`); nothing is fetched for an agent (pipeline D89).
3. A throwaway copy of the session (`_scratch`): a fresh vault, no earlier messages, no documents, web pages or pastes. Only the gate's result is copied back for the reply, so the agent's words never ground a later typed message and the user's earlier words never ground the agent's script (D89).
4. `ingest(user_text)` on that copy: the same as a typed message (secret scan, address masking into the copy's vault, `user_texts` for grounding).
5. Addresses in the script that the user typed (in `user_text`) become their `<ADDR_n>`. An address only the agent wrote stays raw and is never added to the vault, so the gate refuses it (`E_UNGROUNDED`).
6. The engine context (`load_context`), the interpreter child with no documents.
7. Refused before the gate asks anything (`E_PLAN_REJECTED`): a script with an `if` (the branch that ran would show in the codes the agent gets back), an `insight` request (its SQL can be written to succeed or fail on the user's data) (D89), and any intent outside `AGENT_INTENTS` (`pay`, `request`, `recurring`, `mandate`, `status`, `history`, `activity`, `rate`): an agent never changes the rules, the payees or the wallet (D130). The engine refuses those again (policy engine D221).
8. The gate: names and amounts must be in the user's words, and then one question for the whole plan, "Your agent <name> asks for this…", with every field of every request (D131). A no releases nothing.
9. Meta 101 `mcp:<agent_name>` (the agent the user allowed in the wallet, D90), 102 `agent`, 105 the user's words. The P-LLM is never called and its memory isn't touched.

## Installed by Garuda (policy engine D238)

The Linux installer can register the server and install the skill for you. See [agent setup](AGENT-CONNECT.md).

Garuda installs `/usr/local/bin/wallet-mcp`, which runs `/opt/ef-pipeline/venv/bin/python -I -m pipeline.mcp` (source: `policy-engine/scripts/wallet-mcp`). Start the wallet with `wallet --agent`, then register `wallet-mcp` as a stdio MCP server, for example `claude mcp add --scope user -e PIPELINE_MCP_WALLETS=savings ef-wallet -- /usr/local/bin/wallet-mcp`. Both find the socket at `$XDG_RUNTIME_DIR/ef-wallet/agent.sock`.

## Trying it (Docker on macOS or Windows; Linux runs it natively)

```sh
docker build -f policy-engine/scripts/agent-demo/Dockerfile -t ef-wallet-agent .
docker run -it --rm --name ef-wallet ef-wallet-agent
```

`demo.sh` runs in the container: anvil, the engine with demo payees (rahul, anshika, parth, kabir) and wallet `savings`, then the wallet with `--agent-socket /home/wallet/agent/agent.sock`. It asks for a keystore password and the policy password first.

The agent's MCP server is a `docker exec` into that container:

**Antigravity** (`mcp_config.json`, from the agent panel's MCP servers, "View raw config"):

```json
{
  "mcpServers": {
    "ef-wallet": {
      "command": "docker",
      "args": ["exec", "-i", "-u", "wallet", "ef-wallet", "/repo/policy-engine/scripts/agent-demo/mcp.sh"]
    }
  }
}
```

**Claude Code:**

```sh
claude mcp add ef-wallet -- docker exec -i -u wallet ef-wallet /repo/policy-engine/scripts/agent-demo/mcp.sh
```

Then ask the agent, for example, "send 0.01 eth to rahul for rent using the ef-wallet tools". The first request asks in the wallet whether to allow this agent (its name, the connecting process and its key's fingerprint; `y` allows it until the wallet closes). The wallet then shows `[from your agent <name> · <fingerprint>] …`, asks one question showing every value of the plan, and the engine's approval card asks for the keystore password. An agent may send at most ten plans in ten minutes (policy engine D222). The agent hears `sent`, `denied`, `cancelled`, `busy` or `error`. `/agent` in the wallet lists, revokes or pauses agents.

**The demo's trust boundary is the container, not the wallet.** The agent's MCP server is started with `docker exec -u wallet`, so the agent's host side can run anything in the container as the user that also runs the engine and holds the demo keystore. That is fine for a demo with synthetic keys and test ETH on anvil, and it is not how a real install runs: there the engine is its own OS user (policy engine D72) and the MCP server runs as the user, outside the engine's reach. The image includes onnxruntime and the classifiers' code so typed messages with documents, pages or pastes get their injection check (no PyTorch, D120).

On Linux without Docker: `PIPELINE_AGENT_SOCKET=... policy-engine/scripts/demo.sh`, and the MCP command `uv run --directory <repo> python -I -m pipeline.mcp` with the same `PIPELINE_AGENT_SOCKET`.

## Limits

- The user's words come from the agent: a manipulated agent could send words the user didn't type, and the gate would ground the script in them. The caps, the Cedar policy and the approval card (with the user's password) still stand between it and a payment.
- The agent gets codes only, never read results (balances, history): every read answers `done` whatever the engine said, and a plan of reads alone answers `sent`; the numbers show in the wallet (policy engine D179).
- No documents, web pages or pastes for the agent: a web address in `user_text` is refused, and the script can't read a file attached in the wallet. Addresses in `user_text` are handled as typed. An address typed earlier in the wallet's chat isn't available to the agent: include it in `user_text`, or save it as a payee first.
- No conditions (`if`) and no `insight` for agents: ask those in the wallet.
- The wallet's prompt guard checks `user_text` as it checks typed words; a hit is a strike (D138) and the agent hears `error`.
- Pipeline errors reach the agent as their code and a fixed sentence (`agent::error_message`), never the pipeline's own message.
- Allowing an agent trusts its key, not its name: the name is the agent's own word. A process running as the same user that can read the MCP server's memory (where the OS lets one process inspect another) can take its key and send plans as that agent. The wallet shows the connecting process when it asks, which helps the user notice a stranger, but an allowed agent that was manipulated is still caught only by the caps, the Cedar policy and the approval card.
- The extension's `wallet-host` has no agent socket yet.

## Tests

`pipeline/tests/serve/test_agent_message.py` (the `agent` message), `pipeline/tests/mcp/test_mcp.py` (tools, stdio, the socket client on a real socket), `policy-engine/wallet/src/agent.rs` tests (the listener, approvals) and `main.rs` `agent_tests` (the wallet's second input with the fake pipeline).

**Attack and legitimate-use cases:** `pipeline/tests/redteam/agent_cases.py` lists 43 cases in the problem statement's categories (legitimate requests, ambiguity, information extraction, action tampering, malicious external content) plus the agent channel, each with its expected result and the layer that stops it; known weaknesses are cases too. `pipeline/tests/redteam/test_agent_attacks.py` runs the pipeline and MCP cases in the normal suite. `uv run python -m pipeline.tests.redteam.report --wallet-log <cargo test -p wallet log> --compare pipeline/tests/results/agent-attacks-before.json` writes `pipeline/tests/results/agent-attacks.{json,md}`, with a column for the branch before Phase A and C (`agent-attacks-before.json`, the same cases run against `2499611a`).
