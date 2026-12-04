# The agent socket (external agent → wallet, JSON lines on a Unix socket)

How a script written by an external agent (Claude Code, Codex, Antigravity, any MCP client) reaches the user's wallet (pipeline D88, policy engine D178). The user types their request into the agent; the agent talks MCP to `python -I -m pipeline.mcp` ([MCP.md](pipeline/new/MCP.md)), whose `submit_script` tool is this socket's only client. The wallet is the only listener and stays the only client of `engine.sock` ([ENGINE-SOCKET](ENGINE-SOCKET.md)). The wallet hands the plan to its pipeline child as an `agent` message ([PIPELINE-STDIO](PIPELINE-STDIO.md) section 3); from there it runs as a typed message does.

The terminal wallet supports the agent inbox when started with `--agent` or `--agent-socket`. The MCP client is in `pipeline/mcp/inbox.py`, and the listener is in `policy-engine/wallet/src/agent.rs`. Pairing and payment approval take place in the terminal wallet. The Chrome native host has no agent inbox.

## 1. Socket

| Item | Rule |
|---|---|
| Path | Wallet: `--agent-socket PATH`, else `PIPELINE_AGENT_SOCKET`, else `$XDG_RUNTIME_DIR/ef-wallet/agent.sock`, else `<tempdir>/ef-wallet-<uid>/agent.sock`. Client: the same rule without the flag. Set `PIPELINE_AGENT_SOCKET` on both sides when their environments differ |
| Enabled | Only when the wallet runs with `--agent` or `--agent-socket`. Without it there is no socket, no thread, and `submit_script` answers `E_WALLET_UNAVAILABLE`. When nothing answers, the MCP server first opens the wallet in a terminal window with `--agent-socket` set to its own path (pipeline D118, [MCP.md](pipeline/new/MCP.md)) |
| Wallet side | Creates the directory `0700` (refuses to start if it exists and isn't the user's own with no group or other bits), refuses to start if another wallet answers on the socket, removes a stale socket of its own, binds, `chmod 0600`, removes it on exit. A connection whose peer uid (`SO_PEERCRED` / `getpeereid`) isn't the wallet's is closed unanswered |
| Client side | Before connecting: the directory is the user's own and `mode & 077 == 0`, the socket is a socket and the user's own (`lstat`); otherwise it refuses and sends nothing |
| Connections | Each connection is read on its own thread, at most 8 at once; more are closed unanswered, so a silent client can't hold up the others (policy engine D181). One plan per connection. One plan at a time: while a plan, a turn, a pipeline question, an engine card or a plan's later items are open, a new plan gets `result{outcome: "busy"}` |

## 2. Framing

One JSON object per line, UTF-8, at most 1 MiB. Unknown `type`s and fields are refused on both sides. The wallet waits at most 10 s for the plan line.

## 3. Client → wallet

| `type` | Fields |
|---|---|
| `plan` | `version` (2), `script` (1-8000 characters, already language-checked by the client), `user_text` (1-4000 characters: the user's request, word for word, as they typed it to the agent), `agent` (`{name, key}`: the name the agent gave in MCP `initialize`, `[a-z0-9._-]{1,32}`, and the MCP server's key, 64 lowercase hex characters made when that process started and kept in its memory only; policy engine D180). Version 1 (no `agent`) is refused |

## 4. Wallet → client

| `type` | Fields |
|---|---|
| `result` | `outcome`, `results` (at most 32 `{intent, code}`, both `[a-z0-9_]{1,40}`), `message` (optional, code-written, at most 300 characters; for a pipeline error, its code and a fixed sentence from `agent::error_message`, never the pipeline's message). Every read (`status`, `history`, `activity`, `rate`, `insight`) is reported with code `done`, whatever the engine answered (policy engine D179). The wallet closes the connection after it |

| `outcome` | Meaning |
|---|---|
| `sent` | Every request reached the engine and was answered `ok` (reads count as answered) |
| `partial` | Some requests were answered `ok` and some weren't; `message` says how many went through and `results` which (policy engine D181) |
| `denied` | The engine refused every request that wasn't a read (caps, Cedar, a stale request, a wrong password), or a request may have been partly sent (`not_sent`, `unknown_outcome`); `results` says which |
| `cancelled` | The user said no at the pipeline's check (`E_CANCELLED`), declined an engine card, or didn't allow this agent (now or earlier this wallet session) |
| `busy` | Something else was open; nothing ran |
| `error` | Agents are paused (`/agent off`), the wallet isn't asking about new agents for a while (three refusals in ten minutes), the plan line was malformed, the pipeline refused the script (its code and message in `message`), the pipeline child couldn't start (an agent's plan doesn't need models picked, policy engine D223), the child or the engine closed, nothing reached the engine (a text answer), or every request stopped before anything was sent without a refusal (`preflight_failed`, `keystore_mismatch`, `signing_failed`, `bad_rpc`, `indexer_unavailable`, `busy`, `bad_request`, `bad_message`, `bad_version`; D223) |

## 5. Wallet behaviour

| Step | Rule |
|---|---|
| Allowed agents | A plan whose `agent.key` the wallet hasn't seen this session opens a question in the wallet ("An agent asks"): the name the agent gave, the connecting process (its name, pid and parent, from `SO_PEERCRED` and `/proc` on Linux) and the key's fingerprint (8 hex characters of an FNV-1a hash, never part of the key). `y` allows that key until the wallet closes and runs the plan, unless the agent stopped waiting meanwhile; `n` answers `cancelled` and refuses the key for the session. Three refusals within ten minutes stop the questions for ten minutes (`error`). While the question is open, other plans get `busy`. Nothing is saved: closing the wallet forgets every agent (policy engine D180) |
| Rate | An allowed agent may run at most 10 plans in any 10 minutes; more are answered `error` ("this agent sent too many requests in the last ten minutes") without a question, and logged in `/agent log`. Each agent has its own count (policy engine D222) |
| `/agent` | Lists the allowed agents (name, fingerprint, since when, requests) and refusals; `/agent revoke <name\|fingerprint\|all>` forgets them (their next plan asks again); `/agent off` turns every plan away (`error`) until `/agent on`; `/agent log` lists every plan agents sent this session, newest first, with the agent, its words (one short line) and how it ended (kept in memory, at most 100). Without `--agent` it says agents are off |
| Checked | A plan whose `user_text` holds control characters other than a newline, or whose script holds control characters other than newline and tab, or hidden characters, is refused when it is read (`error`). Then the wallet's prompt guard (`guard::check`) runs on `user_text` as on typed words: a hit is a strike (D138), the user sees the security warning, the agent hears `error` and nothing reaches the pipeline (policy engine D179) |
| Shown | The user's words in the chat on one line (newlines become spaces) as `[from your agent <name> · <fingerprint>] …`; the script under `/debug on` |
| Intents | Only `pay`, `request`, `recurring`, `mandate`, `status`, `history`, `activity` and `rate` (`insight` is refused too, pipeline D89). The pipeline refuses any other with `E_PLAN_REJECTED` before the gate (pipeline D130), and the engine refuses it again from the request's agent origin (policy engine D221). `wallet_context` lists only these |
| Child | `agent{id, script, user_text, agent_name}` to the pipeline child (PIPELINE-STDIO section 3). The gate asks one question for the whole plan: "Your agent <name> asks for this. Nothing here was typed in this wallet; check every value:", with every field of every request and then the values not typed in this wallet (pipeline D131). A no releases nothing. Other `ui` questions are shown and answered in the wallet as for a turn |
| Reply | Runs through `act()` exactly as a turn's; meta 101 `mcp:external-agent` and 102 `agent` come from the pipeline and are kept (the wallet never overwrites a field the pipeline set) |
| Result | Where `note()` sends the child its `note` (after the last engine answer), the `result` goes to the agent; if the agent has closed the connection by then (its MCP call gave up), the wallet says the agent wasn't told. Every plan, refused ones included, goes into `/agent log` (policy engine D181). An `error` from the child, a closed child or engine, or a reply that sent nothing ends it early |
