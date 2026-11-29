# The agent socket (external agent → wallet, JSON lines on a Unix socket)

How a script written by an external agent (Claude Code, Codex, Antigravity, any MCP client) reaches the user's wallet (pipeline D71, policy engine D145). The user types their request into the agent; the agent talks MCP to `python -I -m pipeline.mcp` ([MCP.md](pipeline/new/MCP.md)), whose `submit_script` tool is this socket's only client. The wallet is the only listener and stays the only client of `engine.sock` ([ENGINE-SOCKET](ENGINE-SOCKET.md)). The wallet hands the plan to its pipeline child as an `agent` message ([PIPELINE-STDIO](PIPELINE-STDIO.md) section 3); from there it runs as a typed message does.

Status: **prototype** on `MVP_harness_ingiration`: the client (`pipeline/mcp/inbox.py`) and the terminal wallet's listener (`policy-engine/wallet/src/agent.rs`). The extension's `wallet-host` doesn't listen yet.

## 1. Socket

| Item | Rule |
|---|---|
| Path | Wallet: `--agent-socket PATH`, else `PIPELINE_AGENT_SOCKET`, else `$XDG_RUNTIME_DIR/ef-wallet/agent.sock`, else `<tempdir>/ef-wallet-<uid>/agent.sock`. Client: the same rule without the flag. Set `PIPELINE_AGENT_SOCKET` on both sides when their environments differ |
| Enabled | Only when the wallet runs with `--agent` or `--agent-socket`. Without it there is no socket, no thread, and `submit_script` answers `E_WALLET_UNAVAILABLE` |
| Wallet side | Creates the directory `0700` (refuses to start if it exists and isn't the user's own with no group or other bits), refuses to start if another wallet answers on the socket, removes a stale socket of its own, binds, `chmod 0600`, removes it on exit. A connection whose peer uid (`SO_PEERCRED` / `getpeereid`) isn't the wallet's is closed unanswered |
| Client side | Before connecting: the directory is the user's own and `mode & 077 == 0`, the socket is a socket and the user's own (`lstat`); otherwise it refuses and sends nothing |
| Connections | One plan per connection. One plan at a time: while a plan, a turn, a pipeline question, an engine card or a plan's later items are open, a new plan gets `result{outcome: "busy"}` |

## 2. Framing

One JSON object per line, UTF-8, at most 1 MiB. Unknown `type`s and fields are refused on both sides. The wallet waits at most 10 s for the plan line.

## 3. Client → wallet

| `type` | Fields |
|---|---|
| `plan` | `version` (1), `script` (1-8000 characters, already language-checked by the client), `user_text` (1-4000 characters: the user's request, word for word, as they typed it to the agent) |

## 4. Wallet → client

| `type` | Fields |
|---|---|
| `result` | `outcome`, `results` (at most 32 `{intent, code}`, both `[a-z0-9_]{1,40}`), `message` (optional, code-written, at most 300 characters). The wallet closes the connection after it |

| `outcome` | Meaning |
|---|---|
| `sent` | Every request reached the engine and was answered `ok` |
| `denied` | The engine refused at least one request (caps, Cedar, a stale request); `results` says which |
| `cancelled` | The user said no at the pipeline's check (`E_CANCELLED`) or declined an engine card |
| `busy` | Something else was open; nothing ran |
| `error` | The plan line was malformed, the pipeline refused the script (its code and message in `message`), the pipeline isn't running, the child or the engine closed, or nothing reached the engine (a text answer) |

## 5. Wallet behaviour

| Step | Rule |
|---|---|
| Shown | The user's words in the chat as `[from your agent] …`; the script under `/debug on` |
| Child | `agent{id, script, user_text}` to the pipeline child (PIPELINE-STDIO section 3). Its `ui` questions (the one usual check) are shown and answered in the wallet as for a turn |
| Reply | Runs through `act()` exactly as a turn's; meta 101 `mcp:external-agent` and 102 `agent` come from the pipeline and are kept (the wallet never overwrites a field the pipeline set) |
| Result | Where `note()` sends the child its `note` (after the last engine answer), the `result` goes to the agent. An `error` from the child, a closed child or engine, or a reply that sent nothing ends it early |
