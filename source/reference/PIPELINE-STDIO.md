# The wallet ↔ pipeline protocol (stdin/stdout JSON lines)

The `wallet` front end starts the Python pipeline as a child process and talks to it over the child's stdin and stdout (policy-engine D94, pipeline D49). This file is the contract between the two, alongside `reference/PIPELINE-OUTPUT.md` (what a request looks like) and `reference/ENGINE-SOCKET.md` (what the wallet says to the engine). The pipeline never holds `engine.sock`, never sees an engine prompt and never sees a password.

There are two front ends. The `wallet` TUI is the one this file describes. The browser extension's native host `wallet-host` (`policy-engine/bridge/`) is the second: it compiles in the wallet's launcher (`wallet/src/helper.rs`, through `#[path]`), so it starts the same child in the same sandbox and speaks this same protocol (policy engine Extension D162, pipeline D81). Where this file says "the wallet", it holds for `wallet-host` too, except that the host keeps its own model settings (`wallet-extension/models.json`, section 5; [policy-engine/EXTENSION-CAMEL.md](policy-engine/EXTENSION-CAMEL.md)).

Status: **Built** on `earlier revision` (Python side: pipeline D59; wallet side: policy engine D110). The onboarding `hint` (policy engine D112) is built on `earlier revision`; the wallet's model settings are picked in its Preferences card (D136, `development`).

## 1. Process

| Item | Rule |
|---|---|
| Start | Dev mode: `<repo>/.venv/bin/python -I -m pipeline.serve`. Setgid mode: only `/opt/ef-pipeline/venv/bin/python -I -m pipeline.serve`, after the ownership check (pipeline I41). Environment cleared, then only `LANG`, `HOME` and `TMPDIR` (both the session dir below), and the variables in section 6 |
| Sandbox | Landlock applied by the wallet before `exec` (section 6). The child calls `prctl(PR_SET_DUMPABLE, 0)` as its first statement, so no other process of the user can attach to it |
| Session dir | The wallet makes a private `0700` temp dir per run and passes it as `TMPDIR`. Attached files are copied into it before `attach` names them; it is the only place the child may write |
| Lifetime | One child per wallet run, started when the wallet starts (imports take seconds). Stdin EOF: the child exits. If the child dies, the wallet says so and restarts it on the next message (policy engine D110); the message it was working on is not re-run |
| stderr | Logs only. The wallet writes it to `$TMPDIR/pipeline.log`, never to the screen. With flowtrace or telemetry on, the front end reads it first: `FT ` lines go to the trace file, `OT ` lines to the telemetry relay ([OBSERVABILITY.md](OBSERVABILITY.md)), the rest to the log |
| Order | One `turn`, `attach`, `ping` or `config` at a time. The wallet sends the next only after the current one's final answer (`reply`, `attached`, `pong`, `ok` or `error`) |

## 2. Framing

- One JSON object per line, UTF-8, at most 1 MiB (`engine_proto::MAX_LINE`). A longer line is a protocol error and the reader closes the pipe.
- Every object has `type`. Unknown `type`s and unknown fields are refused (`error` with `bad_message`); both sides use `deny_unknown_fields`-style parsing.
- A message that expects an answer carries `id` (1-64 chars of `[A-Za-z0-9_.:-]`); its answer carries `re`. Wallet ids start with `w`, pipeline ids with `p`.

## 3. Wallet → pipeline

| `type` | Fields | Answered by |
|---|---|---|
| `hello` | `id`, `version` (1), `mode` (`dev` or `setgid`), `config` (section 5), `ready` (the engine's last `ready` object, verbatim) | `hello` |
| `ready` | `ready` (a fresh engine `ready`, e.g. after a network switch) | nothing |
| `config` | `id`, `config` (section 5, whole object, replaces the old one) | `ok` |
| `turn` | `id`, `segments`: `[{kind: "typed" \| "paste", text}]` (bracketed paste in the TUI becomes a `paste` segment), `hint` (optional, code-written text such as an onboarding question; shown to the P-LLM as context, never as the user's words), `trace` (optional, a W3C `traceparent` sent only while the front end's telemetry is on: the pipeline's spans become its children, [OBSERVABILITY.md](OBSERVABILITY.md), pipeline D114; an invalid one is `bad_message`) | zero or more `ui` and `query`, then `reply` or `error` |
| `agent` | `id`, `script` (1-8000 characters: a script an external agent wrote over MCP), `user_text` (1-4000 characters: the user's words as they typed them to the agent), `agent_name` (`[a-z0-9._-]{1,32}`: the agent the user allowed in the wallet, policy engine D180). Sent only by a wallet started with `--agent` ([AGENT-INBOX.md](AGENT-INBOX.md), pipeline D88). No P-LLM: `user_text` is ingested as a typed message in a throwaway copy of the session (no earlier messages, documents or vault), the script runs on the interpreter and the gate checks it in its normal mode; a web address in `user_text`, an `if` or an `insight` request is `E_PLAN_REJECTED` (pipeline D89); meta 101 `mcp:<agent_name>` (pipeline D90), 102 `agent`. `trace` (optional) as for `turn` | zero or more `ui` and `query`, then `reply` or `error`, as for `turn` |
| `attach` | `id`, `path` (inside the session dir), `name` (the file's original name, for messages), `private` (optional bool: only a local model may read the file, and the user isn't asked about sending it off the machine; pipeline D132) | zero or more `ui` (one asks before a remote document model may read the file, unless `private`), then `attached` or `error` |
| `detach` | `id`, `handle` (optional, `$docN`: only that file; pipeline D142) | Removes the handles for explicitly attached files, or only `handle`; the other files keep theirs. Inline web and pasted sources remain part of the conversation. Returns `ok`. |
| `clear` | `id` | Clears the planner's conversation, grounding text, result notes, and inline sources. Explicitly attached files and settings remain available. Returns `ok`. |
| `safety` | `id`, `level` (`easy`, `medium`, `hard`) | `ok` |
| `ping` | `id`, `role` (`pllm` or `qllm`), `which` (`primary` or `fallback`) | `pong` |
| `answer` | `re`, `value`: `true`/`false` for `confirm`; option index or `null` for `choose`; `once`, `always` or `never` for `fallback` | nothing |
| `done` | `re`, then the engine's `done` fields (`ok`, `code`, `message`, `data`) for a relayed `query`, or `{ok: false, code: "refused", message}` when the wallet refuses it | nothing |
| `note` | `results`: `[{intent, code}]`, what the engine answered for the last message, whoever planned it (the mock or the pipeline), so a follow-up ("do the same for bob") can be planned | nothing |

## 4. Pipeline → wallet

| `type` | Fields | Wallet does |
|---|---|---|
| `hello` | `re`, `version` (1), `documents` (bool: the document checks are installed), `web` (bool: Playwright is installed) | Shows nothing; refuses attachments/URLs locally when false, naming the install command |
| `ui` | `kind: "say"`, `text` | Prints a progress line |
| `ui` | `kind: "show"`, `title`, `text` | Shows the text verbatim in a panel (safety reports are code-written) |
| `ui` | `id`, `kind: "confirm"`, `question`, `lines[]` | Shows the question and lines, asks yes/no, sends `answer` |
| `ui` | `id`, `kind: "choose"`, `question`, `options[]` | Shows a picker, sends `answer` with the index or `null` |
| `ui` | `id`, `kind: "fallback"`, `role`, `failed` (`{backend, model}`), `error` (short text), `fallback` (`{backend, model}`) | Asks "use the fallback once / always / never"; `always`/`never` also saves `on_fail` (`auto`/`off`) for that role in the wallet's model settings and sends a new `config` after the turn |
| `query` | `id`, `query` (an `engine_proto::Query` object, e.g. `{"what": "context"}`) | Forwards it on `engine.sock` as `{"type": "query", "id": <own id>, "query": ...}` and sends the engine's `done` back as `done{re}`. Both front ends allow `context`, `schema`, `recent` (with `results: false`), and the fixed history SELECT for one payment replay. Any other query is answered `refused` without reaching the engine. Replay history is read by code and shown to the user for confirmation outside model context. |
| `reply` | `re`, `reply` (below), `attach` (optional: `{"<index>": ["$doc1"]}`, which requests of the reply carry which attached file) | Runs it as a `pipeline::Reply` through `act()`, the same path as the mock's answers, so cards, `Plan`/`If` and `Sequence` work unchanged |
| `attached` | `re`, `handle` (`$docN`), `band` (`proceed`, `report`, `ask`, `block`) | Shows "attached as $doc1" |
| `pong` | `re`, `ok`, `backend`, `model`, `message` | Shows the result of the test call |
| `ok` | `re` | |
| `error` | `re`, `code` (the pipeline's `E_*` code or `bad_message`), `message` (safe to show) | Shows the message |

### The `reply` object

Parsed by the wallet's `reply.rs` (`parse`), the same shapes the removed Groq stub used:

| Shape | Becomes |
|---|---|
| `{"chat": "<text>"}` | `Reply::Chat`; shown labelled as the assistant (model text, never on a card) |
| `{"blocked": "<why>"}` | `Reply::Blocked`; the request is refused: a security warning with the reason (cut to 200 characters) and one strike (policy engine D118) |
| `{"intent": "preference", "name": n, "value": v}` | `Reply::Pref`; only opens the Preferences card with `v` staged, and the user applies it with Enter (policy engine D129, D130). `n` is one of `default_wallet`, `batch_mode`, `recurring_method`, `watchdog`, `reads`, `planner_provider`, `extractor_provider`, `planner_model`, `extractor_model`; `v` is at most 64 characters with no `://` or control characters. Never inside `steps` or a `plan`; never sent to the engine |
| a single request object (`{"intent": ...}`) | `Reply::Submit` |
| `{"steps": [request, ...]}` | `Reply::Sequence` (dependent requests, one engine lock) |
| `{"plan": [item, ...]}` | `Reply::Plan`; an item is a request or `{"if": {"read": "balance", "wallet": w} \| {"read": "weekly_left", "payee": p} \| {"read": "sql", "sql": s}, plus "op", "value"}, "then": [items], "else": [items]}`. The wallet reads the value and runs one branch (pipeline D50); the value never goes back to the pipeline |

Requests arrive as the release gate built them: `requested_at` and meta set, names lowercased, addresses checksummed. The wallet fills only what is missing (`requested_at`, meta 102/105, and 200/201/202 for a plan) and never overwrites a field the pipeline set. Attached files: the wallet keeps `handle → file` from `attached` and adds the file bytes to the `submit` (or the `sequence` step) the `attach` map names; the pipeline never sends file contents.

## 5. `config`: model settings

Written by the wallet from the user's model settings (`wallet-host`: `~/.config/wallet-extension/models.json`; the wallet: `~/.config/wallet/models.json` plus one `<provider>.key` per provider or the provider's env var, all `0600`, policy engine D136), so the child reads no files from the user's home. Each role is a provider (`groq`, `openai`, `openrouter`, `custom`: a `remote` endpoint named after it, `custom-planner` / `custom-extractor` for custom; `ollama`: `local`) and a model. The wallet always sends `fallback: null` and `on_fail: "off"`, so it never sees a `ui` `fallback` or sends `ping` today; both stay in the protocol.

```json
{
  "pllm": {"primary":  {"backend": "local",  "model": "qwen2.5:7b-instruct"},
           "fallback": {"backend": "remote", "endpoint": "openrouter", "model": "meta-llama/llama-3.3-70b-instruct"},
           "on_fail": "ask"},
  "qllm": {"primary":  {"backend": "local",  "model": "qwen2.5:7b-instruct"},
           "fallback": null,
           "on_fail": "off"},
  "local":  {"host": "http://127.0.0.1:11434", "timeout": 60},
  "remote": {"openrouter": {"base_url": "https://openrouter.ai/api/v1", "key": "<key>", "timeout": 90}},
  "safety": "medium",
  "inference": {"mode": "normal", "proxy_socket": null},
  "default_payer": "savings"
}
```

| Field | Rule |
|---|---|
| `backend` | `local` (Ollama at `local.host`) or `remote` (an OpenAI-compatible endpoint named by `endpoint`, a key of `remote`; in zkAPI mode `endpoint` only names the provider, `remote` is empty and the call goes through the wallet's proxy, pipeline D116) |
| `on_fail` | `auto` (use the fallback without asking), `ask` (a `ui` `fallback` first), `off` (report the failure). A failure is: unreachable, timed out, or JSON still invalid after one repair |
| `local.host` | Loopback only (`127.0.0.1`, `localhost`): local calls are not masked (pipeline D58) |
| `remote.*` | `base_url` (`https://` only, except `http://127.0.0.1` / `localhost` for local OpenAI-compatible servers), `key` (may be empty), `timeout` |
| defaults | Fresh wallet preferences select OpenRouter (`meta-llama/llama-3.3-70b-instruct`) for the planner and Ollama (`qwen2.5:7b-instruct`) for the extractor. The wallet sends `fallback` null, `on_fail` `off`, and `local` `http://127.0.0.1:11434` / 60 s; on a Garuda install `local` is Garuda's own Ollama at `http://127.0.0.1:11435`, which the wallet and `wallet-host` start while they run (policy-engine D194). A Garuda install also writes the first `models.json` from its installation map. |
| remote consent | Picking a remote provider in the wallet's Preferences card is the user's consent (ENGINE-SOCKET section 4, D136); the pipeline masks names and addresses before every remote call (`CloudMasker`) |
| `safety` | The document level for content attached from now on |
| `default_payer` | The wallet the user picked with `--payer`, or `null` |
| `proxy` | Optional. `socks5h://127.0.0.1:<port>` (or `localhost`, `[::1]`), nothing else: remote model calls go through this Tor proxy; Ollama and loopback endpoints never do. Sent only in normal inference mode while Enhanced privacy is selected and a role is remote (`WALLET_TOR_SOCKS`, default `127.0.0.1:9050`; policy engine D185, pipeline D94). An invalid value or a non-null `proxy` in zkAPI mode is `E_CONFIG` |
| `inference.mode` | `normal` (default): use each role's configured local or remote provider as before; `zkapi`: route Remote roles through the wallet-owned proxy and Local roles through Ollama |
| `inference.proxy_socket` | `null` in normal mode; the wallet's private session UDS path in zkAPI mode |

In zkAPI mode the wallet removes provider endpoints and keys while retaining each role's backend and model name. Remote calls use `POST /v1/chat/completions` over the wallet's Unix socket with `X-Wallet-Model-Role: pllm` or `qllm`. A missing or unavailable socket fails the Remote call. A Local role still uses Ollama.

When assistant reads are off, the TUI clears the wallet context passed to the child and refuses wallet-data queries and read-bearing plans from it (policy-engine D210).

## 6. Sandbox (wallet side)

Applied with Landlock by `wallet --sandbox-exec`, a fresh run of the wallet binary that drops `pe-clients`, restricts itself and then `exec`s the interpreter (policy engine D110). If the kernel has no Landlock, the wallet says so once and runs the child without it (dev mode) or refuses (setgid mode).

| Access | Paths / ports |
|---|---|
| Read + execute | The install (`<repo>` in dev mode, `/opt/ef-pipeline` in setgid mode), `/usr`, `/lib`, `/lib64`, `/etc` and the target of `/etc/resolv.conf`, `/proc`, `/sys/devices/system/cpu`, `/dev/urandom`, a uv-managed interpreter's prefix, the Playwright browsers dir and the two injection model dirs: documents and web pages/pastes (all three under the install in setgid mode: `browsers`, `models`, `web_models`) |
| Read + write | The session dir, `/dev/shm` (Chromium), `/dev/null` |
| TCP connect | 443, plus the port of `local.host` and the port of any loopback `remote` endpoint in normal mode. In normal mode, the Tor `proxy` port is also allowed when configured for remote model calls (D185). Landlock restricts ports rather than hosts (policy engine INADEQUACIES 66). A `config` that changes the allowed port set restarts the child |
| UDS connect | In zkAPI mode, the wallet-owned zkAPI proxy socket inside the session directory already granted read/write access |
| Not reachable | Everything else, including the rest of `$HOME` (keystores, the wallet's settings) |

Variables passed: `LANG`, `HOME`, `TMPDIR`, `PLAYWRIGHT_BROWSERS_PATH`, `INJECTION_MODEL_DIR`, `WEB_INJECTION_MODEL_DIR` (pipeline D106, I63), `HF_HUB_OFFLINE=1`, and in dev mode with `FLOWTRACE=1` also `FLOWTRACE=1` (`reference/pipeline/new/FLOWTRACE.md`). Tracing adds no sandbox access: the child's `FT ` lines go out on stderr and its interpreter child writes a temp file in the session dir. While the front end's telemetry is on it also passes `EF_OTEL=1`; that adds no sandbox access either: the `OT ` lines go out on stderr (pipeline D114).
