# The agent socket (external agent → wallet, JSON lines on a Unix socket)

How a script written by an external agent (Claude Code, Codex, Antigravity, any MCP client) reaches the user's wallet (pipeline D88, policy engine D178). The user types their request into the agent; the agent talks MCP to `python -I -m pipeline.mcp` ([MCP.md](pipeline/new/MCP.md)), whose `submit_script` tool is this socket's only client. The wallet is the only listener and stays the only client of `engine.sock` ([ENGINE-SOCKET](ENGINE-SOCKET.md)). The wallet hands the plan to its pipeline child as an `agent` message ([PIPELINE-STDIO](PIPELINE-STDIO.md) section 3); from there it runs as a typed message does.

Status: **prototype** on `MVP_harness_ingiration`: the client (`pipeline/mcp/inbox.py`) and the terminal wallet's listener (`policy-engine/wallet/src/agent.rs`). The extension's `wallet-host` doesn't listen yet.

## 1. Socket

| Item | Rule |
|---|---|
| Path | Wallet: `--agent-socket PATH`, else `PIPELINE_AGENT_SOCKET`, else `$XDG_RUNTIME_DIR/ef-wallet/agent.sock`, else `<tempdir>/ef-wallet-<uid>/agent.sock`. Client: the same rule without the flag. Set `PIPELINE_AGENT_SOCKET` on both sides when their environments differ |
| Enabled | Only when the wallet runs with `--agent` or `--agent-socket`. Without it there is no socket, no thread, and `submit_script` answers `E_WALLET_UNAVAILABLE` |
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
| `denied` | The engine refused every request that wasn't a read (caps, Cedar, a stale request, a wrong password); `results` says which |
| `cancelled` | The user said no at the pipeline's check (`E_CANCELLED`), declined an engine card, or didn't allow this agent (now or earlier this wallet session) |
| `busy` | Something else was open; nothing ran |
| `error` | Agents are paused (`/agent off`), the wallet isn't asking about new agents for a while (three refusals in ten minutes), the plan line was malformed, the pipeline refused the script (its code and message in `message`), the pipeline isn't running, the child or the engine closed, or nothing reached the engine (a text answer) |

## 5. Wallet behaviour

| Step | Rule |
|---|---|
| Allowed agents | A plan whose `agent.key` the wallet hasn't seen this session opens a question in the wallet ("An agent asks"): the name the agent gave, the connecting process (its name, pid and parent, from `SO_PEERCRED` and `/proc` on Linux) and the key's fingerprint (8 hex characters of an FNV-1a hash, never part of the key). `y` allows that key until the wallet closes and runs the plan, unless the agent stopped waiting meanwhile; `n` answers `cancelled` and refuses the key for the session. Three refusals within ten minutes stop the questions for ten minutes (`error`). While the question is open, other plans get `busy`. Nothing is saved: closing the wallet forgets every agent (policy engine D180) |
| `/agent` | Lists the allowed agents (name, fingerprint, since when, requests) and refusals; `/agent revoke <name\|fingerprint\|all>` forgets them (their next plan asks again); `/agent off` turns every plan away (`error`) until `/agent on`; `/agent log` lists every plan agents sent this session, newest first, with the agent, its words (one short line) and how it ended (kept in memory, at most 100). Without `--agent` it says agents are off |
| Checked | A plan whose `user_text` holds control characters other than a newline, or whose script holds control characters other than newline and tab, or hidden characters, is refused when it is read (`error`). Then the wallet's prompt guard (`guard::check`) runs on `user_text` as on typed words: a hit is a strike (D138), the user sees the security warning, the agent hears `error` and nothing reaches the pipeline (policy engine D179) |
| Shown | The user's words in the chat on one line (newlines become spaces) as `[from your agent <name> · <fingerprint>] …`; the script under `/debug on` |
| Child | `agent{id, script, user_text, agent_name}` to the pipeline child (PIPELINE-STDIO section 3). Its `ui` questions (the one usual check) are shown and answered in the wallet as for a turn |
| Reply | Runs through `act()` exactly as a turn's; meta 101 `mcp:external-agent` and 102 `agent` come from the pipeline and are kept (the wallet never overwrites a field the pipeline set) |
| Result | Where `note()` sends the child its `note` (after the last engine answer), the `result` goes to the agent; if the agent has closed the connection by then (its MCP call gave up), the wallet says the agent wasn't told. Every plan, refused ones included, goes into `/agent log` (policy engine D181). An `error` from the child, a closed child or engine, or a reply that sent nothing ends it early |

## 6. `wallet submit`: a plan file, no socket (policy engine D186)

Status: **prototype** on `MVP_agent_cli`, next to the socket. A coding agent with a shell needs no MCP server and no wallet already open: it writes a plan file and runs `wallet submit`. The skill that teaches it is `agent-skill/ef-wallet/` (`SKILL.md`, and `reference.md` generated by `uv run python -m pipeline.catalog.agent_skill`).

| Step | Rule |
|---|---|
| Plan file | One JSON object with exactly `script` and `user_text`, and optionally `agent` (`[a-z0-9._-]{1,32}`, default `agent`). The same checks as a socket plan (`agent::parse_submission`): lengths, control characters, hidden characters in the script. At most 1 MiB. `-` reads it from stdin |
| `wallet submit` | Drops the setgid group, never opens `engine.sock`. Makes a job folder `$XDG_RUNTIME_DIR/ef-wallet/jobs/<32 hex>` (else `<tempdir>/ef-wallet-<uid>/jobs/...`), 0700 under 0700 parents, and writes `plan.json` (0600) with the checked plan and its own pid as `waiter`. Folders older than a day are removed on the next submit |
| Window | Opens a new terminal window running the fixed command `wallet --run-plan <job>`. macOS: an `open.command` file (0700) in the job folder, `open -a Terminal` (or `EF_WALLET_TERMINAL`) through LaunchServices, never AppleScript. Linux (needs `DISPLAY` or `WAYLAND_DISPLAY`): `EF_WALLET_TERMINAL`, else the first of `x-terminal-emulator`, `gnome-terminal`, `konsole`, `xfce4-terminal`, `kitty`, `alacritty`, `foot`, `xterm`, started by an `sh` that exits at once so the window isn't a descendant of the agent's shell. No window (`--no-window`, no desktop, no terminal found): the command is printed on stderr for the user to run in their own terminal |
| `--run-plan DIR` | The folder and `plan.json` must be this user's with no group or other bits (`submit::load`). A bad plan, or no engine, is answered `error` in the result file at once. Once the engine has said `ready` and nothing else is open (`launched_tick`), the user is asked as for a new agent ("An agent asks"); the window's key is random and its own, so the yes covers this plan only. Then the plan runs exactly as a socket plan (section 5: guard, child, check, `act()`, card) |
| Result | The same `result` line as section 4, written whole to `result.json` (0600) through a temporary file and a rename. If the `waiter` has exited (signal 0 fails) before the yes or the run, the plan doesn't run |
| Output | `wallet submit` waits for `result.json` (default 600 s, `--wait SECONDS`), passes on only a well-formed `result` (anything else becomes `error`), removes the job folder and exits 0 for `sent`, 1 for `partial`, `denied` or `cancelled`, 2 for `busy`, `error` or no answer in time ("don't submit this plan again") |
