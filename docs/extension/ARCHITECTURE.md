# Browser extension: Architecture

How the Chrome extension and its native host work, as built on `extension-wallet-fix`. Edit in place so it always describes the current code. Decisions are in [DECISIONS.md](DECISIONS.md), limits in [INADEQUACIES.md](INADEQUACIES.md), feature and error status in [EXTENSION.md](EXTENSION.md). The engine's side of every message is in [ENGINE-SOCKET.md](../ENGINE-SOCKET.md), and the request format in [PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md).

## 1. The idea

The extension is a second front end for the same policy-engine daemon the terminal `wallet` uses. Nothing in the browser is trusted with a decision:

- The browser pages only draw what the engine sent and pass on what the user typed or clicked.
- The native host (`wallet-host`) is the trust boundary (D119). It decides what may reach the engine, builds or stamps every request, makes the model call, and only lets the approval window answer a question the engine has actually asked.
- The assistant (`mock_pipeline.py`) turns words into requests. Its output is untrusted, like any LLM's: the engine re-validates everything and the approval card is built from the engine's resolved data, never from model text.
- The engine resolves names, enforces caps and policy, asks for passwords and signs. The extension never sees a private key, and the keystore password goes from the approval window to the engine without being stored anywhere.

## 2. Processes and pieces

```
 Chrome (the user's profile)                          the user's account                     policy-engine user
┌────────────────────────────────────────┐       ┌──────────────────────────────┐        ┌──────────────────────┐
│ side panel        approval window      │       │ wallet-host  (native host)   │ unix   │ policy-engine daemon │
│ panel.html/.js    approve.html/.js     │       │  allow-lists, stamps,        │ socket │  resolve, caps,      │
│ cards.js menu.js  (only password       │ port  │  binds answers to prompts,   │───────▶│  Cedar, prompts,     │
│ sessions.js        fields)             │──────▶│  model call                  │ engine │  sign, cast          │
│        ▲  port "panel"  ▲ port "approve"│native │      │ stdin/stdout JSON lines │ .sock  └──────────────────────┘
│        └── background.js (service      │ msg   │      ▼                       │
│            worker): one native port,   │       │ mock_pipeline.py (child)     │──▶ nothing (no socket,
│            saved chats, roles          │       │  commands by rule, model     │    network or key)
└────────────────────────────────────────┘       │  answers → requests          │
                                                 └──────┬───────────────────────┘
                                                        │ HTTPS (key held by the host)
                                                        ▼
                                              Groq, or ollama on 127.0.0.1:11434
```

| Piece | File(s) | Runs as | Holds |
|---|---|---|---|
| Side panel | `extension/panel.html`, `panel.js`, `cards.js`, `menu.js`, `sessions.js`, `common.js`, `ui.css`, `icons.js`, `theme.js` | Chrome page | The visible chat, wallet bar, menu pages. Sends text, files, reads, menu actions, admin ops |
| Approval window | `extension/approve.html`, `approve.js` | Chrome popup window | The only password and confirm inputs |
| Service worker | `extension/background.js` | Chrome extension worker | The one native port, the open conversation, saved chats, who may send what |
| Native host | `policy-engine/bridge/src/bin/wallet-host.rs` | The user (setgid `pe-clients` only to connect, then dropped) | The engine socket, the child's pipes, the model key, the open request and open prompts |
| Assistant | `extension/native-host/mock_pipeline.py` | The user, as a child of the host, `python3 -I`, empty environment | The model's chat history (10 turns) for the open conversation |
| Engine | `policy-engine` daemon | Its own OS user | Store, history, keystores, policy password, everything that decides |

The manifest (`extension/manifest.json`) pins the extension ID (`efbnkdiacejkfegcmcagkbiaeofljflh`) with its `key`, opens the side panel on the toolbar button, and sets the CSP `script-src 'self'`. The host manifest (`com.ef.wallet.json`) allows only that origin.

## 3. Message paths

Every arrow is one of four protocols.

### 3.1 Pages ↔ service worker (`chrome.runtime` ports)

- A page connects with a port named for its role: `panel` or `approve`. `trusted()` accepts it only if the sender is this extension and the sender's URL is that role's page, so a role can't be claimed from a message.
- The panel may send: `user_text` (text, up to 8 files, the chosen wallet), `read`, `action`, `admin`, `review` (bring the open approval forward), and the conversation messages `s_new`, `s_open`, `s_rename`, `s_pin`, `s_delete`, `s_clear_all`.
- Only the approval window may send `answer`, and only for the prompt that is open.
- The worker broadcasts the host's messages and its own state (`conn`, `ready`, the open prompt, `thinking`, the working steps) to the pages.

### 3.2 Service worker ↔ host (Chrome native messaging)

Frames are a 4-byte little-endian length and a JSON object. Chrome starts a `wallet-host` process for each `connectNative("com.ef.wallet")` and stops it when that port closes; the worker keeps one port, so one host runs per browser profile, and a rebuilt binary is only picked up on a new port (INADEQUACIES #70).

| Browser → host | What the host does |
|---|---|
| `hello` | Sends `hello` to the engine; the engine's `ready` comes back and is relayed |
| `user_text` | Checks the text (up to 4000 chars), attachments (up to 8, about 600 KB) and wallet name, holds the attachments for this turn, and gives the text to the assistant. A new `user_text` waits until the assistant ends the previous turn |
| `reset` | A saved chat was opened: its last 10 turns go to the assistant as history |
| `query` | Only the menu's fixed reads (`UI_QUERIES`: directory, caps, tags, mandates, pending, context, log, tx) |
| `read` | A status section or history page, built by the host from a fixed shape |
| `action` | A fixed template: mark a request paid, cancel a request, remove a payee, add a wallet, switch network (with an RPC). The host writes the request |
| `admin` | Passed to the engine as it is, after a shape check, as the one open request (D123). The engine asks for the policy password or a card where it would for the CLI |
| `answer` | Sent to the engine only if its `re` is a prompt the engine opened and nobody answered |
| anything else, `submit`, `sequence` | Refused with a notice |

Every engine line is relayed to the browser unchanged (up to 1,000,000 bytes). The host also sends its own `assistant`, `notice` and stage messages.

### 3.3 Host ↔ assistant (JSON lines on the child's stdin and stdout)

The host starts the child on the first `user_text`: `python3 -I <WALLET_PIPELINE>` with a cleared environment (`PATH=/usr/bin:/bin` only), no inherited socket (Rust opens it close-on-exec) and stderr discarded. Lines from the child are capped at 256 KB.

| Host → child | Child → host |
|---|---|
| `user_text` (id, text, wallet) | `query`: names only (`CHILD_QUERIES`: directory, tags, context, schema, recent) |
| `reset` (history) | `llm`: a model request body; the host makes the call |
| `query_result` | `reply` / `error`: text for the user |
| `llm_result` | `request` (+ `show`), `sequence` (up to 8 steps), `admin` |
| `result`: the engine's `done` for the child's request | `read`: a `tx`, `recent`, `responses` or `context` read shown to the user; the child learns only whether it worked |
| `cond_result`: one value | `cond`: a plan's condition read (`balance`, `weekly_left`, `sql`); the host computes the single value |
| | `networks`, `end` (the turn is over) |

The full list, with fields, is the docstring at the top of `mock_pipeline.py`.

### 3.4 Host ↔ engine (`engine.sock`)

The host speaks the protocol in [ENGINE-SOCKET.md](../ENGINE-SOCKET.md) like any client: `hello`, `query`, `submit`, `sequence`, `admin`, `answer`. Ids tell the engine's answers apart: `s<n>` for the open request, `p:<child id>` for the child's queries (answered to the child, never to the browser), `c:<n>` for condition reads. The socket is `WALLET_SOCKET`, else `/run/policy-engine/engine.sock`.

## 4. A chat turn, end to end

"pay kabir 0.0001 for books":

1. The panel sends `user_text` with the chosen wallet. The worker records it in the open conversation and passes it on.
2. The host stores the text (meta 105) and any attachments, marks the turn open, and writes `user_text` to the child.
3. The child checks whether it is a typed command (`command()`, fixed rules, D125). It isn't, so it asks the host for the directory and tags (`query`), builds the system prompt from those names, and sends `llm` with the conversation history.
4. The host makes the model call (section 5) and returns `llm_result`.
5. The child parses the model's one JSON object (`to_actions`): a request, `steps`, a `plan`, `chat` or `unsupported`. It normalizes the request (`norm_request`), refuses forms that would drop part of the answer (D129), and checks the result against the user's own words (`check_wallet`, `trim_history`, D130). A bad answer gets one retry with the reason.
6. The child sends `request` `{"intent":"pay","payer":"savings","payees":["kabir"],"amounts":["0.0001"],"tags":["books"]}`.
7. The host stamps it (`stamp()`): `requested_at` from its own clock and meta `{"102":"extension","105":<the user's words>}`, replacing whatever the child wrote. It adds the attachments only to a `pay`. It submits it as `s<n>`, the one open request.
8. The engine resolves kabir, checks caps and policy, and sends `prompt` `kind:"approve"` with the resolved card. The host accepts the prompt only because its `re` is the open request (`prompt_allowed`, RED-TEAM R1) and relays it.
9. The worker opens `approve.html` as a popup window (470 × 780). The window draws the card from the engine's fields only: payee and full address, amount, caps, this week's total, gas, tag, the timer. The user types the keystore password.
10. The approval window sends `answer`. The worker passes it on only from the approve role and only for the open prompt; the host only if the engine opened that prompt. The engine signs in its own process (D74) and sends.
11. The engine's `done` goes to the browser (the panel shows "Sent …" and the tx) and back to the child as `result`. With nothing left to send, the child sends `end`; the next `user_text` can now go through.

The panel's working indicator shows the real stages as they happen: reading your wallets, understanding the request, the wallet's checks, waiting for approval.

### Other paths

- **Typed command** ("batch mode B", "remove tag rent", "tx 0x…"): step 3 matches it, and steps 4 and 5 are skipped. Commands never reach the model or its history, since one may hold a provider URL with a key.
- **Several requests** (D126): `steps` that depend on each other go as one engine `sequence` (up to 8). A `plan` sends independent requests one at a time, each after the previous `result`. An if/else asks the host for one value (`cond`): the balance, a payee's weekly cap left, or one SQL number; the child compares it, and the model never sees it.
- **Reads shown to the user** (status, history, insight, activity): the request carries `show`, the host lets it through to the page (`SHOWS`), and `cards.js` draws the card from the engine's rows.
- **Admin ops**: from the panel's commands or the child's typed commands, sent as the one open request; the engine's prompts for them come to the approval window like any other.
- **Menu pages**: the panel's `query`, `read` and `action` messages go straight to the host, never through the model.

## 5. The model call

The child writes the request body; `wallet-host` sends it (`llm()`), so the key never reaches the child or the browser.

| Setting | Effect |
|---|---|
| `~/.config/ef-wallet/groq_key` or `GROQ_API_KEY` | Groq, `openai/gpt-oss-120b`, JSON mode |
| `~/.config/ef-wallet/ollama_model` or `WALLET_OLLAMA_MODEL` | The local model used when Groq answers that a quota is used up (D128) |
| `WALLET_LLM=ollama` | Every call goes to ollama |
| `WALLET_OLLAMA_CTX` | ollama's context window, 2048 to 131072, default 8192 |

ollama is called on its native `/api/chat` with `format: "json"`; an answer whose prompt filled the window is refused rather than used (D129). On a Groq 429 the child reads which limit was hit and how long to wait; a per-minute wait under 20 s is waited out once (D128).

## 6. State and storage

| What | Where | Notes |
|---|---|---|
| Saved conversations | `chrome.storage.local`: `sessions_v1` (the list) and `ev_<id>` (one chat's records, up to 300) | What the user saw. Never a password, file contents or raw engine data. Not encrypted (INADEQUACIES #73) |
| Chosen wallet, theme, prompt history | The panel's `localStorage` | Per browser profile |
| Open request, open prompts, turn lock, attachments for this turn | `wallet-host` memory | Gone when Chrome closes the port |
| Model history | The child's memory, 10 turns | Refilled from the saved chat on `reset` |
| Host log | `$XDG_STATE_HOME/ef-wallet/wallet-host.log`, else `~/.local/state/ef-wallet/wallet-host.log` | Directory 0700, file 0600, `O_NOFOLLOW`; message types only, never their size (RED-TEAM R2) |
| Model key, local model name | `~/.config/ef-wallet/groq_key`, `~/.config/ef-wallet/ollama_model` | Read by the host only |
| Wallet data, history, keystores | The engine | Never in the browser |

## 7. Install modes

| | setgid (real) | demo (no root) |
|---|---|---|
| Engine | The system daemon on `/run/policy-engine/engine.sock` | `scripts/demo.sh` on a local anvil, socket in `/tmp/wallet-demo.*/` |
| Host binary | `/usr/local/bin/wallet-host`, root-owned, group `pe-clients`, mode 2750, ACL for the user | `~/wallet-host` |
| How it reaches the socket | The setgid group, dropped right after connecting | The socket path found at launch (RED-TEAM R1: the newest `/tmp/wallet-demo.*` socket) |
| Assistant | `/usr/local/lib/ef-wallet/mock_pipeline.py`, root-owned, so the child can't rewrite itself | `~/mock_pipeline.py` |
| Registered by | `extension/native-host/install.sh --mode setgid` (Linux), `install.ps1 -Mode setgid` (Windows + WSL) | `--mode demo` / `-Mode demo` |

`WALLET_SOCKET` and `WALLET_PIPELINE` override the socket and the assistant; a wrapper script named in the host manifest can set them, as the test runs did. On Windows, `install.ps1` registers a `.bat` that starts the host inside WSL through `wsl.exe`.

## 8. What protects what

| Property | Held by |
|---|---|
| No request the user didn't ask for is signed | The engine's approval card and keystore password, built from resolved data (D119); the host refuses browser `submit` and `sequence` |
| The model can't set the time or the channel | `stamp()` overwrites `requested_at` and meta 102/105 |
| A password goes only to a question the engine asked | Three checks: worker (approve role, open prompt), host (`prompts` set), and the host drops a `prompt` that isn't for its open request (`prompt_allowed`) |
| Web pages and other extensions can't talk to the host | `trusted()` on every port, no `onConnectExternal`, `allowed_origins` in the host manifest |
| The assistant can't reach the engine, the network or the key | Child has no socket, an empty environment and no key; its queries are names only; it sees one value per condition, never rows |
| Model text doesn't claim success | Only the engine's `done` reports a result; fixed sentences for unsupported features (D127) |
| No XSS in the pages | Everything drawn with `textContent`; links only for a valid tx hash on a fixed explorer; CSP `script-src 'self'` |
| One request at a time | The host's `busy` and the turn lock; the engine answers `busy` to anything else on the connection meanwhile |

What isn't protected is in [INADEQUACIES.md](INADEQUACIES.md) (the unsandboxed child, unencrypted chats, admin ops with no prompt, unread attachments) and RED-TEAM R1 (demo mode's socket choice).

## 9. Limits in the code

| Limit | Value | Where |
|---|---|---|
| Browser → host frame | 1 MiB | `MAX_FROM_CHROME` |
| Host → browser frame | 1,000,000 bytes | `MAX_TO_CHROME` |
| User text | 4000 characters | `MAX_TEXT` |
| Attachments | 8 files, 820,000 base64 bytes (about 600 KB) | `MAX_ATTACH_FILES`, `MAX_ATTACH_B64` |
| Child line, model body | 256 KB each | `MAX_FROM_CHILD`, `MAX_LLM_BODY` |
| `sequence` steps | 8 (the engine's limit) | `MAX_STEPS` |
| History sent on `reset` | 10 turns, 2000 characters each | `MAX_HISTORY`, `MAX_HISTORY_TEXT` |
| Saved chat records | 300 per chat | `EVENTS_MAX` in `background.js` |
| Networks | sepolia, ephemery, hoodi, anvil | `NETWORKS` in the host and the assistant |
