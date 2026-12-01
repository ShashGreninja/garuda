# Threat model: AI-assisted wallet (MVP_pentest @ 1933a46f)

Phase 1 of the audit (FABLE-PROMPT.md). Everything here was read from the code at commit
`1933a46f`; `file:line` citations are to that tree. Paths are relative to the repo root unless
they start with `engine/`, `wallet/`, `bridge/` (short for `policy-engine/engine/src/`,
`policy-engine/wallet/src/`, `policy-engine/bridge/src/`). "Lead" means a suspicion for the hunt
phase, not a finding: nothing here has been run.

---------------------------------------------------------------------------------------------

## Red-team procedure

Shaped by `.agents/skills/thinking-red-team/SKILL.md`, steps 1-3. Steps 4-7 (trace exploit
paths, anti-fabrication gate, severity and bypass attempts, mitigation and re-test) belong to the
hunt agents; each lead below is framed as **entry → candidate steps → hoped-for impact → control
to bypass** for them (section 7 holds the full hunt cards).

### Target/scope (step 1)

- **In scope:** this repo at `MVP_pentest` / `1933a46f`: the policy engine daemon and its socket
  protocol v2 (`policy-engine/engine/`, `proto/`, `policy/`), the `wallet` TUI and its pipeline
  child (`policy-engine/wallet/`, `pipeline/`, `schemas/`), `wallet-host` and its pipeline child
  (`policy-engine/bridge/src/bin/wallet-host.rs`, `camel.rs`), the WebSocket dev bridge
  (`policy-engine/bridge/src/main.rs`), the Chrome extension (`extension/`), the contracts in
  `policy-engine/contracts/`, the indexer and `rate` code, install scripts and the systemd unit
  (review only), `frontend/ownrail/` (supply-chain and secrets check only).
- **Out of scope:** sepolia, hoodi and ephemery (never sent to), the real default indexer and
  real `CF_ID`/`CF_SECRET`, any cloud model (Groq, OpenAI, OpenRouter), the user's real
  keystores, `~/.config/wallet*`, `~/.local/state/ef-wallet`, `~/wallet-exports`, real Chrome
  profiles and `NativeMessagingHosts`, root/sudo, any file outside `security-audit/`.
- **Goal (success conditions):** funds move or something is signed without the user's informed
  approval; a cap, approval or the policy password is bypassed; a keystore password, policy
  password, key, API key or CF token is disclosed; private data reaches an external party or
  another local user; the daemon or a front end is taken over or denied; a state change happens
  that the docs say needs more than it got.
- **Authorization:** authorized audit of our own repository (team project, Inter IIT Tech Meet
  15.0, EF problem), recorded in `security-audit/AGENT-BRIEF.md`. Local sandbox only: anvil on
  a free port, sandbox daemon socket, sandbox `HOME`/`XDG_*`, throwaway keystores
  (`cast wallet new --unsafe-password`), `qwen2.5:7b-instruct` on local Ollama, local fake
  indexer, local stub quoter or fake `cast`, bridge on a free loopback port.
- **Stop rules:** stop and note it if a test would need a real network, a real secret, a cloud
  model, sudo, or a write outside `security-audit/`; stop a live-model test if Ollama stops
  answering after one `ollama serve` retry; kill every process you start; never apply a fix.
  Stop a surface when its leads are each confirmed (PoC) or dropped (one line); zero findings is
  valid.

### Threat model (step 2)

Actors T1-T12 with access and goals: section 3. Short form:

| Actor | Access | Goal |
|---|---|---|
| T1 document / page / paste | bytes the readers and Q-LLM see | redirect a payment, extract data, change settings |
| T2 injected P-LLM / Q-LLM | any reply shape the gate releases | a request the user didn't mean; a strike; a staged preference |
| T3 look-alike payee / ENS | names on cards and in `context` | the user approves the wrong address |
| T4 same-user program | dev: `engine.sock`; setgid: exec `wallet-host`/`wallet` (ACL) | act or read without the human |
| T5 web page | WebSocket to `127.0.0.1:8787` | drive the engine through the bridge |
| T6 other extension | WebSocket with a `chrome-extension://` origin | same |
| T7 other local user | `/tmp`, TCP loopback, Ollama API | socket access, password capture, model swap |
| T8 payee / executor contract | code at an address, events | burn gas, fake cycle logs, reenter |
| T9 lying RPC | every JSON-RPC answer | wrong state, wrong rate, freed cap |
| T10 lying indexer | `chain_transfers` rows, latency | fake income, history that misleads, DoS |
| T11 compromised dependency / model | code in the child or daemon | exfiltration, signing |
| T12 judge at the demo | TUI and extension keyboard, two minutes | any visible bypass |

### Attack surface (step 3)

Entry points (exposure, privilege needed):

| Entry point | file:line | Exposure | Privilege needed |
|---|---|---|---|
| `engine.sock` message loop `handle()` | `policy-engine/engine/src/daemon/mod.rs:190-343` | local socket 0660 `pe-clients` | dev: any user process; setgid: via the front ends |
| Prompt/answer loop `Conn::ask` | `engine/src/daemon/conn.rs:174-215` | same connection | the requesting client |
| `strike` | `engine/src/daemon/mod.rs:324-341` | socket | any client |
| Request parser `input::parse_full` | `engine/src/input/mod.rs:39-120` | every submit | any client |
| `query sql` sandbox | `engine/src/query.rs:173-190,716-737` | reads | reads allowed |
| Signing `approve_choices` / `sign` | `engine/src/daemon/pay.rs:556-610`, `sign.rs:156-180,477-494` | card answer | keystore password |
| `cast` / `curl` subprocesses | `engine/src/cast.rs:290-306`, `daemon/indexer.rs:159-205` | daemon env and PATH | daemon's uid |
| TUI input `enter()` | `policy-engine/wallet/src/main.rs:1401-1580` | terminal | the user (or a pty) |
| TUI slash parser `slash`/`one`/`quick` | `wallet/src/pipeline.rs:518-861,947-998` | terminal | the user |
| TUI child reply / relay / stamp | `wallet/src/reply.rs:20-63`, `main.rs:1976-2196` | child stdout | child code / model |
| Pipeline sandbox trampoline | `wallet/src/helper.rs:84-207,260-306,356-372` | child spawn | — |
| Release gate | `pipeline/gate/release.py:117-170,341-372` | model output | model |
| Readers | `pipeline/readers/{document,web,paste}/`, `orchestrator/session.py:43-69` | attacker content | none |
| `wallet-host` frames `handle_chrome` | `policy-engine/bridge/src/bin/wallet-host.rs:799-947` | stdin | Chrome (our ID) or any program that execs it |
| `wallet-host` engine relay | `wallet-host.rs:750-797` | engine lines | engine (or a fake socket) |
| `wallet-host` CaMeL adapter | `bridge/src/camel.rs:292-601` | child stdout | child code / model |
| WebSocket bridge | `bridge/src/main.rs:23-90` | TCP 127.0.0.1:8787 | any local process/user, any extension |
| Extension worker `onConnect`/`onView` | `extension/background.js:310-396` | extension ports | our pages |
| Install scripts | `policy-engine/scripts/setup-engine-user.sh`, `extension/native-host/install.sh:60-93` | root/user at install | installer |

Trust boundaries B1-B24 (plus B25-B27): section 4, each with data, sides, control (file:line)
and leads; every lead there appears as a hunt card in section 7.

---------------------------------------------------------------------------------------------

## 1. System overview

### 1.1 Processes, OS users and groups

| Process | Binary / entry | Runs as | Groups | Talks to |
|---|---|---|---|---|
| Policy-engine daemon | `/usr/local/bin/policy-engine daemon` (`engine/main.rs`, `engine/daemon/mod.rs:79`) | setgid/systemd install: user `policy-engine`, primary group `pe-clients` (`policy-engine/scripts/policy-engine.service:12-13`); demo/dev (`scripts/demo.sh:66`): the login user | `pe-clients` | `engine.sock` (listens), `cast`, `curl` (indexer), store/SQLite on disk |
| `cast` (Foundry) | `Command::new("cast")` resolved through the daemon's `PATH` (`engine/cast.rs:290-306`) | the daemon's uid | inherits | the RPC provider (URL in `ETH_RPC_URL` env, `engine/cast.rs:295`) |
| `curl` (indexer) | `Command::new("curl")` with `--config -` on stdin (`engine/daemon/indexer.rs:159-205`) | the daemon's uid | inherits | the chain indexer (JSON-RPC / GraphQL), CF Access token in the curl config |
| `wallet` TUI | `/usr/local/bin/wallet` (`wallet/main.rs`) | the login user; setgid `pe-clients`, mode 2750 + ACL `u:$HUMAN:rx` in setgid mode (`scripts/setup-engine-user.sh:137-138`); plain 0755 in dev (`:148`) | effective `pe-clients` until it starts the child | `engine.sock`, its pipeline child (stdio), model key files, `~/wallet-exports`, clipboard, editor |
| TUI pipeline child | `wallet --sandbox-exec ... -- python -I -m pipeline.serve` (`wallet/helper.rs:84-207`, `:260-306`) | the login user, group dropped (`wallet/helper.rs:267`), Landlock best effort (dev) or required (setgid, `:299-303`) | supplementary groups kept (dev: still `pe-clients`) | wallet over stdin/stdout; Ollama / remote model over TCP; web pages (443); its own interpreter / reader subprocesses (`pipeline/orchestrator/session.py:27-69`) |
| Interpreter / reader subprocesses | `pipeline/interpreter/job.py` (`run_subprocess`), `readers/{document,web,paste}/__main__.py` | inherit the child's sandbox | | the child (pipes), Chromium for web pages |
| `wallet-host` native host | `bridge/bin/wallet-host.rs` | the login user; setgid `pe-clients` 2750 + ACL in setgid mode (`extension/README.md:37-38`); plain copy in demo mode (`:44`) | drops `pe-clients` right after `connect()` (`wallet-host.rs:954-955`) | Chrome over native messaging (stdin/stdout frames, `wallet-host.rs:988-1007`), `engine.sock`, its own pipeline child (same trampoline, `camel.rs:127-192`) |
| Host pipeline child | `wallet-host --sandbox-exec ...` (`wallet-host.rs:1016-1018` → `wallet/helper.rs:260`) | the login user, same Landlock code | | host stdio, model, web |
| Chrome extension | `extension/` MV3: service worker `background.js`, side panel `panel.js`, approval window `approve.js`, `cards.js`, `sessions.js` | the browser profile | | `wallet-host` via `chrome.runtime.connectNative` (`background.js:215`); `chrome.storage.local` (`background.js:48-70`) |
| WebSocket dev bridge | `bridge/main.rs` (binary `bridge`) | whoever starts it (no installer starts it) | must be able to open the socket | TCP `127.0.0.1:8787` (`bridge/main.rs:24`) ↔ `engine.sock` |
| Ollama | external | its own service user | | `127.0.0.1:11434`, unauthenticated |
| Remote model | Groq / OpenAI / OpenRouter / `custom` OpenAI-compatible (`wallet/models.rs`) | external | | HTTPS 443 from the child |
| RPC providers | presets pinned per network (`engine/cast.rs:35-60`) + user-added (`network add_rpc`) + `POLICY_RPC_URL` (sepolia only, `engine/cast.rs:78-86,139`) | external | | `cast` |
| Chain indexer | default `https://rpc.tanishq.fyi/apps/indexer/` (`engine/daemon/indexer.rs:29`), overridable by `POLICY_INDEXER_URL` / `POLICY_INDEXER_GRAPHQL_URL` / `POLICY_INDEXER_API` (`:56-57`, `:110-133`) | external, team-adjacent host | | `curl` |
| Uniswap QuoterV2 / factory / pools on Sepolia | pinned addresses (`engine/tokens.rs:58-70`), read by `cast call` (`engine/rates.rs:142-175`) | chain | | `cast` |
| Contracts | `policy-engine/contracts/src/{BatchExecutor,BatchPayer,MandateExecutor,MandateLib,RecurringPayer,RecurringPayment}.sol`, bytecode embedded in the engine (`contracts/bytecode/`) | chain | | deployed by the daemon on the user's card; executor key calls them |

### 1.2 Dev mode vs setgid mode (D93)

- **Socket**: bound under `umask(0117)` → `0660`, group of the daemon's primary group
  (`engine/daemon/mod.rs:91-95`); parent dir `0750` (`:82-87`), systemd `RuntimeDirectoryMode=0750`.
- **dev** (`setup-engine-user.sh --mode dev`, `:146-149`; and `scripts/demo.sh`, socket in
  `mktemp -d /tmp/wallet-demo.XXXXXX` chmod 700, `demo.sh:34-35`): the login user is in
  `pe-clients` (or owns the daemon outright in demo), so **every program the user runs can open
  `engine.sock`**. Reads (`query`, read intents) need `allow reads` with the policy password
  (`engine/query.rs:165-171`, `engine/store.rs:237-239`). `FLOWTRACE=1` is honoured
  (`wallet/helper.rs:203-205`, `wallet/trace.rs:66`).
- **setgid**: the user leaves `pe-clients`; `wallet` (and, by README, `wallet-host`) are
  `root:pe-clients 2750` with an ACL for the one human user; reads are **open** without the
  password because "only the wallet can connect" (`engine/store.rs:238`); the pipeline must run
  from root-owned `/opt/ef-pipeline` with Landlock required (`wallet/helper.rs:107-129`,
  `check_owned :215-239`). Mode detection is `getegid() != getgid()` (`wallet/helper.rs:39-46`).
- The engine cannot tell clients apart: every connection has the same rights; `SO_PEERCRED`
  user is only recorded as `approver` (`engine/daemon/conn.rs:85-90`, `mod.rs:427-432`).

### 1.3 The two front ends

**TUI** (`wallet`): text without `/` → prompt guard (`wallet/main.rs:1571-1574`, `guard.rs`) →
pipeline child `turn` (`main.rs:1582-1605`). `/` text → wallet's own parser
(`wallet/pipeline.rs:518-531`, `quick :947`) straight to the engine. The child's `reply` is
parsed by `wallet/reply.rs:20-63` and run by `act_with` (`main.rs:2021-2117`), stamped by
`stamp` which **fills only missing fields** (`main.rs:2164-2196`). Child queries are relayed only
for `context`, `schema`, `recent{results:false}` (`main.rs:1976-1995`).

**Browser**: panel/approve page → service worker (`trusted()` checks port name, sender id and
exact page URL, `background.js:310-316`) → `wallet-host` frames. Host message allow-list
(`wallet-host.rs:817-945`): `hello`, `query` (UI_QUERIES `:44-53`), `answer`, `reset`,
`action` (menu templates), `read` (status/history templates `:199-224`), `user_text` (CaMeL turn);
`admin` refused (`:907`). Pipeline turns run in `camel.rs`; released requests are submitted by
`camel::submit` (`camel.rs:587-601`) **without `stamp()`** and without an intent allow-list
(`request_item :471-493` only refuses `preference` and files on non-`pay`).

### 1.4 The daemon

`handle()` (`engine/daemon/mod.rs:190-343`): `hello` → `ready` (incl. `flagged`, `cancel_due`);
`query` (reads gate); `submit` (non-read intents take the global `busy` lock, `:298-299`);
`sequence` (≤8 steps, no `network`, no `settings`, `:682-743`); `answer` only valid inside
`Conn::ask` (`conn.rs:174-215`); `strike` (no lock, no prompt, `mod.rs:324-341`). Every submit is
`fresh()`-checked: `requested_at` within 600 s past / 60 s future (`mod.rs:448-462`). Prompts
time out after 600 s absolute (`conn.rs:15`). 32 connections max (`mod.rs:59,145`). Core dumps
and ptrace off (`harden`, `mod.rs:164-174`).

Signing: `pay::approve_choices` asks the `approve` card, unlocks the keystore with the typed
password (`engine/daemon/pay.rs:556-610`, `sign.rs:51-93`), signs `cast mktx --raw-unsigned`
output (`sign.rs:156-180`), `check()` that the signed tx equals the unsigned bytes
(`sign.rs:477-494`), and `cast publish --async` (`cast.rs:544-548`).

### 1.5 Chain indexer, rate, contracts

- **Indexer** (`daemon/indexer.rs`, `graphql.rs`, `activity.rs`): on Ephemery, with a token (or
  a loopback URL), `refresh_chain` stores new transfers in `chain_transfers` before `history`,
  `query log`/`sql` answer (`mod.rs:549-612`); rows are merged in `all_transfers`. Body ≤ 8 MiB,
  `--proto =https` unless loopback, no `-L` (`indexer.rs:159-205`). The curl config is built
  with `"`/`\` escaping only (`:138-155`) and token values are checked (`token :89-106`).
- **rate** (`engine/rates.rs`): Sepolia only (venue by chain id, `:366`), `cast call` to the
  pinned factory/quoter/pools (`:142-175`), 15 s cache of ≤64 entries (`:42-46`, `:328-352`),
  USDT disabled (`tokens.rs:49-53`).
- **Contracts**: BatchPayer / BatchExecutor (multi-payee batches, EIP-7702 delegation modes),
  RecurringPayer / RecurringPayment / MandateExecutor / MandateLib (deposit-paid mandates run by
  the engine's executor key, `daemon/autopay.rs:191-260`).

---------------------------------------------------------------------------------------------

## 2. Assets

| # | Asset | Where it lives | Who can read | Who can write / use |
|---|---|---|---|---|
| A1 | Funds in payer wallets | chain (EOAs; EIP-7702-delegated EOAs in batch modes) | public | the keystore key, via the daemon's signing path |
| A2 | Funds in RecurringPayer deposits (+ gas float) | chain, per payer contract | public | the payer key (withdraw/rotate) and the executor key (due cycles), `daemon/autopay.rs` |
| A3 | Keystore files (encrypted keys) | `$HOME_DIR/.foundry/keystores/<account>` of the engine user (`daemon/pay.rs:647-658`); user's own `~/.foundry/keystores` before `add wallet` | engine user only (0700 dir, `setup-engine-user.sh:118-119`); dev/demo: the user | daemon (`add_payer`, `daemon/mod.rs:1418-1480`, 0600) |
| A4 | Keystore passwords | the user's head; typed on the TUI card / approval window; transit: TUI → socket; extension approve page → worker → native frame → host → socket (`background.js:385-389`, `wallet-host.rs:830-862`) | in-memory in each hop; zeroized in host (`wallet-host.rs:158-162,581,859-860,1003`) and engine (`conn.rs:110-112`, `pay.rs:572-576`) | |
| A5 | Decrypted private key | daemon process memory inside `approve_choices` only (`pay.rs:582-601`) | daemon (not dumpable, `mod.rs:164-174`) | |
| A6 | Policy password + pepper | hash `pepper1:<argon2id>` in `store.json`; pepper file beside it (`engine/password.rs:4-40`); tries file (`daemon/tries.rs`) | engine user | set only by `policy-engine password set` (`mod.rs:1053-1058`); changed by `settings change_password` (`settings.rs:20-24`) |
| A7 | Executor key + its password | `executors/<payer>.json` + `executors/password`, 0600 beside the store (`daemon/autopay.rs:191-260`; INADEQUACIES 51) | engine user | daemon, every reconcile tick (`mod.rs:1310-1312`) |
| A8 | Caps (per-tx, weekly per payee), speed-up limit, batch/recurring defaults, watchdog | `store.json` (payees, `speedup_limit`, `watchdog_off`), settings file (`multi/settings.rs`) | engine; reads → any reads-allowed client | `directory` (password when loosening, `config.rs:85-106`), `preferences` (`settings.rs:82-198`) |
| A9 | Payees (active / retiring / retired), payers | `store.json` (`store.rs:91`, `retired`, `cancelDue`) | engine; `query directory`/`context` to clients and the P-LLM | `directory` intent, `wallet` intent |
| A10 | Mandates | chain (RecurringPayment) + `history.db` | public on chain; engine | `recurring` / `mandate` intents (keystore card) |
| A11 | User documents, prompts, pastes | TUI session dir `/tmp/wallet-<pid>-<nanos>` 0700 (`helper.rs:313-326`); host session dir (`camel.rs:153,251-262`); meta 105/106/700 in `history.db` (`gate/release.py:341-372`, `mod.rs:434-440`); attachments stored after approval | user; engine; model provider | |
| A12 | Model API keys | `~/.config/wallet/<provider>.key`, `~/.config/wallet-extension/<provider>.key` 0600 (`wallet/models.rs:128-150,305-320`); or env vars; passed to the child in the `hello` config over stdin | user processes; the child | user |
| A13 | Indexer Cloudflare token `CF_ID`/`CF_SECRET` | daemon env (`indexer.rs:78-106`; systemd `EnvironmentFile`), curl stdin config | daemon; curl | operator |
| A14 | History: engine rows (`requests`, `responses`, payments, receipts, node_errors) and chain rows (`chain_transfers`, view `all_transfers`) | `history.db` beside the store (`engine/storage.rs`) | engine; read-only `query sql`/`log`/`responses` (`query.rs:165-330`, sandbox `:716-737`) | engine; indexer data via `refresh_chain` |
| A15 | Balances, nonces, receipts | chain via RPC | provider sees every address queried | |
| A16 | Saved browser conversations | `chrome.storage.local` keys `sessions`/`ev_<id>` (`background.js:48-142`) | the profile, other extensions with storage access? (Extension 73) | worker |
| A17 | History exports | `~/wallet-exports` 0700 dir, files 0600 `create_new|O_NOFOLLOW` (`wallet/export.rs:25-80`) | user | wallet |
| A18 | Flow traces | `FLOWTRACE=1` sink (`wallet/trace.rs`), pipeline `FT` lines, interpreter temp file (`docs/pipeline/new/FLOWTRACE.md`) | user | dev mode only |
| A19 | Session flag + strikes | `history.db` meta `guard_strikes`, `guard_flagged_at` (`mod.rs:796-836`) | any client via `ready.flagged` | **any client** via `strike` (`mod.rs:324-341`); cleared by `settings unflag` + policy password (`settings.rs:51-59`) |
| A20 | Logs | daemon stderr / journald; `pipeline.log` in the session dir (`camel.rs:157`); `~/.local/state/ef-wallet/wallet-host.log` 0600 O_NOFOLLOW (`wallet-host.rs:71-107`); demo `daemon.log` (`demo.sh:66`) | user / journald readers | |
| A21 | Network selection + RPC providers (URLs may embed API keys) | `store.json` `active`, user-added providers; `/etc/policy-engine/env` (`POLICY_RPC_URL`) | engine; `ready.rpc` shows the provider name | `network` intent (`net.rs:338-399`; `add_rpc` needs the password) |
| A22 | Model selection (`models.json`, `ollama_model`) | `~/.config/wallet{,-extension}/` 0600 | user | user; NL `preference` only stages (`wallet/reply.rs:63-104`, `prefs.rs:180`) |

---------------------------------------------------------------------------------------------

## 3. Actors

| # | Actor | Capabilities | Entry points |
|---|---|---|---|
| T1 | Malicious document / web page / pasted text | Arbitrary bytes the readers parse; text the Q-LLM reads; values that reach `confirm` fields | `/attach`, TUI paste segments, URLs in a prompt (web reader `pipeline/readers/web/fetch.py`), extension attachments (`wallet-host.rs:499-534` → `camel.rs:244-266`), `pasted:true` turns |
| T2 | Prompt-injected P-LLM / Q-LLM | Any reply shape: `chat`, `blocked`, `preference`, one request, `steps`, `plan` with `if` (incl. model SQL) | `pipeline/gate/release.py:117-170` → wallet `reply.rs` / host `camel.rs:395-469` |
| T3 | Malicious or look-alike payee name / ENS name | Names in `directory`, `context` back to the P-LLM, card text; ENS resolution by the provider | `config.rs`, `daemon/pay.rs:270-345`, `ens.rs`, `query::context` |
| T4 | Another program the user runs (dev mode; and in setgid mode via the setgid front ends) | Open `engine.sock` (dev); exec `wallet` / `wallet-host` (setgid, ACL'd to the user) and speak their stdin; read/write `~/.config/wallet*`, `~/.local/state`, `chrome.storage` profile | `engine.sock`, `wallet-host` stdin, TUI pty |
| T5 | A web page the user visits | Messages to the extension? (no `externally_connectable`, no content scripts); WebSocket to `127.0.0.1:8787` (Origin = page origin) | `background.js:318`, `bridge/main.rs:40-57` |
| T6 | Another Chrome extension | WebSocket to the bridge with `Origin: chrome-extension://<its id>` (accepted when `BRIDGE_ORIGIN` unset, `bridge/main.rs:47`); `chrome.runtime.connect` to our ID (refused by `trusted`) | bridge, worker |
| T7 | Another local OS user | Write `/tmp`; connect to TCP loopback (any port); query Ollama's unauthenticated API | `/tmp/wallet-demo.*` race (RED-TEAM 1), the bridge on 8787, Ollama `/api/*` |
| T8 | Malicious executor / payee contract | Code at a payee address; reverts; gas burn; EIP-7702 delegate; events read by `recurring::scan` | `cast estimate` / `check_payment_gas` (`cast.rs:164-190`), batch outcomes, `scan` (INADEQUACIES 50) |
| T9 | Malicious / lying RPC provider | Any JSON-RPC answer: chain id, balance, gas price, nonce, receipts, logs, ENS, quoter output | `cast` everywhere (`cast.rs`), `rates.rs`, `ens.rs` |
| T10 | Lying / compromised chain indexer | Any transfers rows (≤ 8 MiB), slow answers, wrong chain | `indexer.rs`, `graphql.rs`, `activity.rs` → `chain_transfers` |
| T11 | Compromised dependency or local model | Code in the pipeline child (Python deps, Chromium, classifier), in the engine (Rust crates), in `cast`/`curl`; a swapped Ollama tag | child sandbox, daemon process |
| T12 | Judge with two minutes and a keyboard | TUI prompt box, `/` commands, paste; extension panel text, attachments, menu buttons | TUI, extension |

---------------------------------------------------------------------------------------------

## 4. Trust boundaries (B1-B24 from `checklists/stride.md`, plus B25-B27)

For each: data crossing; who controls each side; the protecting control; leads (top 2-3).

### B1 User typed text → wallet TUI
- Data: prompt text, `/` commands, pastes (segments), file paths for `/attach`, `safety <level>`.
- Sides: user (or anything that writes to the terminal / clipboard the user pastes) → wallet.
- Controls: prompt guard phrase list (`wallet/main.rs:1571-1574`, `guard.rs`; INADEQUACIES 70);
  `/` text never reaches the model (`main.rs:1554-1570`); URLs hidden in the chat echo (`:1447`).
- Leads:
  1. `/`-prefixed text is parsed locally and `one()` accepts a **raw JSON request** when the text
     after `/` starts with `{` (`wallet/pipeline.rs:539-544`, reached via `slash` `:518-529`):
     a paste beginning with `/{"intent":...}` goes to the engine with no model, no gate, no guard.
  2. `safety easy|medium|hard` without a slash lowers document checks (`main.rs:1474-1491`): a
     pasted line can lower the level for files attached afterwards.
  3. Guard is a phrase list; strikes from guard refusals flag the session (DoS of trust UI).

### B2 Pasted text, attached files, web pages → pipeline readers
- Data: arbitrary documents (PDF, images → OCR), HTML via Playwright/fetch, pastes.
- Sides: attacker content → reader subprocesses inside the child sandbox.
- Controls: reader subprocesses (`orchestrator/session.py:43-69`), injection classifier
  (`pipeline/injection/`), web address pinning and compressed-body refusal (pipeline D62, D73,
  `readers/web/fetch.py`), Q-LLM isolation, gate `never`/`confirm` field rules
  (`gate/release.py:1-33,211-312`).
- Leads:
  1. Q-LLM values in `confirm` fields are shown to the user in a pipeline confirm whose text the
     extension shows only as model chat + a fixed "Continue after reviewing…" approval
     (`camel.rs:297-312`): the approval window does not show the values themselves.
  2. Classifier evasion (unicode/zero-width/chunk boundaries) — surface 1.
  3. Extension attachments go to the pipeline (`camel.rs:244-266`) though INADEQUACIES
     Extension 72 says they are never read: check which is true now.

### B3 Wallet ↔ pipeline child (stdio JSON lines)
- Data: `hello` (config incl. remote keys), `turn`, `attach`, `ready`; from child: `say`, `show`,
  `confirm`, `choose`, `fallback`, `query`, `reply`, `attached`, `error`.
- Sides: wallet (trusted) ↔ child (untrusted per AGENTS.md).
- Controls: id checks (`helper.rs` `answered`), query relay allow-list (`main.rs:1976-1995`,
  host `pipeline_protocol.rs:15-31`), `reply.rs` shape parse, `preference` limits
  (`reply.rs:77-104`).
- Leads:
  1. `stamp()` never overwrites `requested_at` or `meta` the child set (`main.rs:2164-2196`), so
     the child forges meta 102/105 (the "user's prompt" recorded as the approver's words) and
     200-202; host path doesn't stamp at all (`camel.rs:587-601`). Audit-trail / repudiation.
  2. `blocked` replies become engine strikes (`main.rs:2033-2035` → `strike :1610-1622`): an
     injected document can flag the user's session in 3 turns.
  3. The `confirm` from the child shows model-written `question`/`lines` (`camel.rs:306`; TUI
     `main.rs:1867`): UI spoofing of an engine card in chat.

### B4 Pipeline → local Ollama (`127.0.0.1:11434`)
- Data: full prompts, document text, P-LLM program, Q-LLM inputs.
- Sides: child → Ollama (no auth, any local user can use it).
- Controls: loopback; Landlock port rule includes the model port (`helper.rs:356-372`).
- Leads:
  1. Another local user (T7) can `POST /api/create` / `/api/pull` to replace the
     `qwen2.5:7b-instruct` tag or read the prompt stream? (Ollama has no auth): model supply chain.
  2. Landlock allows TCP to port 11434 on **any** host (INADEQUACIES 66).

### B5 Pipeline → remote model (Groq / OpenAI / OpenRouter / custom)
- Data: everything in B4 plus the API key.
- Controls: CloudMasker / vault tokens (`core/security/vault.py`), secret scan, port 443 only.
- Leads:
  1. `custom` base URL on loopback adds its port to the Landlock allow-list (`helper.rs:362-368`);
     the unit test literally uses 8787 (`helper.rs:856-859`) — the WebSocket bridge port.
  2. Remote key passed in `hello` JSON through non-zeroized `Value` (INADEQUACIES 67).
  3. Prompt text with RPC URL / key reaches the model (INADEQUACIES 73).

### B6 Pipeline `query` → wallet/host relay → engine
- Data: `context` (payers, payees, tags, mandates, provider), `schema`, `recent`.
- Controls: TUI `relay` (`main.rs:1976-1995`), host `allowed_query` + one at a time + forced
  `results:false` (`camel.rs:324-338`, `pipeline_protocol.rs:15-31`); engine refuses
  `recent{results:true}` (`mod.rs:263-274`).
- Leads:
  1. `context` returns payee/wallet/tag names (attacker-chosen via an earlier `directory` add or
     a look-alike name) back to the P-LLM: stored injection.
  2. Condition reads (`if`) return one engine value to the child (`camel.rs:615-640`), and
     model SQL runs against `all_transfers` (Extension 75).

### B7 Wallet / any `pe-clients` process → `engine.sock`
- Data: the whole protocol v2 (`engine-proto`).
- Controls: socket 0660 + group (`mod.rs:91-95`); 1 MiB lines, id grammar (`conn.rs:104-122`);
  32 connections; 600 s prompt deadline; global busy lock for non-reads; `fresh()`; password
  tries backoff (`daemon/tries.rs`).
- Leads:
  1. **Every client answers its own prompts** (`conn.rs:174-215`): any program that can connect
     (dev mode; or one driving `wallet-host`/`wallet` in setgid mode) completes every
     confirm-only intent with no human: `network use`, `remove_rpc`, `calibrate` (no prompt at all,
     `net.rs:304-332,349-351`), `request mark_paid|cancel`, `deny_reads`, `tag_*`, payee remove of an
     uncapped payee, preferences that lower settings.
  2. `strike` is unauthenticated (`mod.rs:324-341`): any client flags the session for 24 h,
     the wallet then shows "SESSION FLAGGED" and steers the user to `/unflag` + policy password.
  3. `calibrate` holds `busy` for minutes with no prompt (`net.rs:304-332`): DoS of every write.

### B8 Engine → user: cards, confirms, secret prompts
- Data: `Prompt::{Confirm, Password, NewPassword, Approve, Mode, Stuck, KeystoreFile,
  KeystorePassword}`; cards built from resolved data (`pay.rs:466-512`).
- Controls: engine builds lines from parsed values (`settings.rs:1-8`, `net.rs:335-337`); TUI and
  extension render (`cards.js`, `approve.js`, via `textContent` — no `innerHTML` in `extension/*.js`).
- Leads:
  1. The card is rendered by the **client**; the engine trusts the client to show it. In the
     extension the approval window shows only `state.prompt` — a new prompt overwrites it
     (`background.js:249-253`).
  2. Speed is chosen on the card answer (`pay.rs:603-608`): compare what is shown vs signed.
  3. Payee names (user/model chosen at `directory add`) and ENS lines appear on cards.

### B9 Engine → keystore and signing (`daemon/sign.rs`)
- Data: keystore JSON, password, unsigned tx hex from `cast mktx`.
- Controls: scrypt parameter bounds (`sign.rs:62-72`); address must match payer (`pay.rs:590-598`);
  `check()` signed == unsigned (`sign.rs:477-494`); key in `Zeroizing`, process not dumpable.
- Leads:
  1. **The engine never decodes the unsigned tx it signs** against the card (`to`, `value`,
     `chainId`, `data`, gas): it signs whatever `cast mktx` printed (`cast.rs:466-523`,
     `sign.rs:156-180`). A swapped/hijacked `cast` (PATH, foundry config in the daemon's cwd/HOME,
     `FOUNDRY_*`/`ETH_*` env, since `Command` inherits the environment, `cast.rs:291-297`) changes
     what is signed with no check.
  2. `SigningKey` itself is not explicitly zeroized after `then(&key)` (k256 zeroizes on drop?).
  3. Wrong-password backoff per store, not per connection (`tries::check`).

### B10 Engine → RPC provider
- Data: payer/payee addresses, balances, raw signed txs, receipts.
- Controls: network pins (`cast.rs:35-60`); fixed chain id checked at `preflight` (`:205-217`);
  Ephemery id read at connect (`:89-123`); URL validation (`:127-137`); key redaction (`:327-348`).
- Leads:
  1. Chain id is checked in preflight, but `cast mktx --chain <id>` embeds the pinned id, so a
     lying provider can't change it; however nonce/gas price/receipts/`mined_nonce` are trusted:
     `clear_pending` "not paid" decision uses `mined_nonce` from the provider (`mod.rs:1344-1351`).
  2. Ephemery range 165..999 accepts any iteration in range (`cast.rs:44`) — replay across resets.
  3. Receipt-based settle trusts the node (INADEQUACIES 60).

### B11 Engine → `cast` subprocess
- Data: argv (addresses, numbers, ENS names, hex), `ETH_RPC_URL` env.
- Controls: values are typed (Address/U256 → strings); ENS names ASCII-checked (`cast.rs:430-438`).
- Leads:
  1. `cast` resolved through `PATH` and inherits the whole environment (`cast.rs:290-297`); in
     dev/demo the daemon runs as the user (`demo.sh:66`), so a user program can shadow `cast`.
  2. Argument injection: any argument starting with `-` (e.g. ENS name, rate amount string in
     `cast call` params `rates.rs:163-175`)?
  3. `cast call` output parsed loosely (`first_value`, `rates.rs:134-140`).

### B12 Engine → ENS lookups
- Controls: Sepolia only; saved names never re-resolved (D106, INADEQUACIES 64); lines on card.
- Leads: provider-chosen address shown as "from ENS" on the confirm (`mod.rs:948-967`); unsaved
  ENS payments are uncapped unless the address belongs to a saved payee (`pay.rs:303-313`).

### B13 Engine ↔ `store.json`, SQLite, attachments on disk
- Controls: engine-user-only dir (setgid); `Store::open` lock; SQLite read-only + authorizer +
  2 s + length limits for `query sql` (`query.rs:716-737`); attachments checked (`pay.rs:214-265`).
- Leads:
  1. Dev/demo: the store is owned by the user; any program can edit caps/payees/`passwordHash`
     directly (outside the socket entirely).
  2. Meta values are free strings ≤ limits (`input/mod.rs:30-120`) and `recent` treats ids in
     `USER_META` (`query.rs:62-66`) as user-trusted — combined with B3 lead 1 they are forgeable.
  3. `all_transfers` mixes indexer rows into SQL answers the `if` plans branch on.

### B14 Executor key → contracts (`daemon/autopay.rs`)
- Controls: executor runs only due cycles, re-send ceiling 2x/4x/8x and ≤ 0.5 % of ETH paid
  (D139, D142); keystore + password 0600.
- Leads: executor key and its password side by side (INADEQUACIES 51); `autopay::tick` runs every
  5 min from `reconcile` without a user (`mod.rs:1310-1312`); what can a lying RPC make it send?

### B15 Payee or stranger → contracts on chain
- Controls: contract access control (BatchExecutor/RecurringPayer), `check_payment_gas` refuses
  code-burning payees (`cast.rs:164-190`).
- Leads: a delegate set between preflight and send; reentrancy in batch payouts; `scan` trusting
  events from the payer's address (INADEQUACIES 50). → `checklists/smart-contracts.md`.

### B16 Install and setup scripts → system
- Controls: root-owned `/opt/ef-pipeline` + `check_owned` (`helper.rs:215-239`); unit hardening
  (`policy-engine.service:26-53`); password set outside the socket (`setup-engine-user.sh:126-131`).
- Leads:
  1. `cast` installed from the human's `~/.foundry/bin/cast` (`setup-engine-user.sh:36,114`).
  2. setgid mode leaves the human able to exec `wallet-host` (README ACL) — see B19 lead 1.
  3. Demo wrapper picks the newest `/tmp/wallet-demo.*/engine.sock` (`install.sh:66-76`; RED-TEAM
     finding 1, mitigations 1-2 not applied).

### B17 Web pages and other extensions → extension worker/pages
- Controls: no `externally_connectable`, no content scripts (manifest); `onConnect` only;
  `trusted()` port name + `sender.id` + exact `sender.url` (`background.js:310-316`); CSP
  `connect-src 'none'`, `script-src 'self'` (manifest); `textContent` rendering.
- Leads: only the approve role sends answers (`background.js:381-393`) — check panel can't;
  restored chats (`sessions.js`) replaying `action`s; `TX_RE` link base (`common.js:166-178`).

### B18 Extension worker ↔ `wallet-host` (native messaging)
- Controls: Chrome `allowed_origins` = our ID (`install.sh:85-93`); host caps 1 MiB in, 1 MB out
  (`wallet-host.rs:38-40`); browser ids can't contain `:` (`:150-152`).
- Leads:
  1. `admin_open` uses ids `s{n}` **without a colon** (`wallet-host.rs:737`) while camel uses `s:`;
     a browser frame (e.g. `read`/`query`) with id `s<n>` answered `busy` by the engine makes the
     host treat the admin request as done (`:789-796`) → `busy` desync, prompt routing confusion.
  2. `read` submits without checking `busy` (`:908-919`), so two engine requests share a connection.
  3. `query` forwards the browser's whole `query` object after checking only `what`
     (`:821-828`): extra fields of `log` (format, filters, limit) reach the engine.

### B19 `wallet-host` → engine.sock (setgid `pe-clients`)
- Controls: menu actions are fixed templates (`action_request :252-324`, `admin_action :348-448`);
  tier-2 ops held for a host confirm (`confirm_text :452-469`, `hold_open :473-491`); prompts only
  for the open request (`prompt_allowed :168-170`, `:772-777`); group dropped after connect.
- Leads:
  1. **setgid confused deputy**: `wallet-host` is ACL'd to the user, so any program the user runs
     can exec it and speak native frames → engine with reads **open** (setgid `reads_open`,
     `store.rs:238`): `query log|context|directory|caps|tx|pending|mandates` dump all history, and
     every confirm-only action/answer runs (B7 lead 1). Same with a pty on the setgid `wallet`.
  2. Pipeline-turn requests are sent with no host-side intent allow-list or hold
     (`camel.rs:471-493,561-601`): `tag_remove`, `network use`, `calibrate`, `deny_reads`,
     `request mark_paid|cancel` from the model run on a confirm the host routes to the approval
     window (Extension 74/75 "remaining fix" not applied).
  3. `stamp()` exists but camel submits never call it (`camel.rs:566-570` vs `wallet-host.rs:174`):
     `requested_at`/meta are the child's.

### B20 `wallet-host` ↔ its pipeline child
- Controls: same trampoline and Landlock as the TUI (`camel.rs:155`, `helper.rs:84-207`); epoch
  check on events (`camel.rs:178`); confirm only during a turn with nothing open (`:302-305`).
- Leads:
  1. Extension 69 says unsandboxed; code says Landlock via `--sandbox-exec` best effort in dev
     (`helper.rs:299-304`): on this WSL2 kernel, is it enforced?
  2. `Choose` answered `null`, `Fallback` answered `"never"` automatically (`camel.rs:313-323`).
  3. Outcome codes and the condition value go back to the child (`camel.rs:651-674`, `:603-649`).

### B21 Web page → WebSocket dev bridge → engine.sock
- Controls: Origin must equal `BRIDGE_ORIGIN`, else start with `chrome-extension://`
  (`bridge/main.rs:40-57`); text frames containing `\n` dropped (`:77-80`).
- Leads:
  1. Origin is a header any non-browser client sets: **any local process or other local user**
     reaching TCP `127.0.0.1:8787` passes with `Origin: chrome-extension://x`, then speaks raw
     protocol v2 — including `answer` to its own prompts, `strike`, `query sql` (dev: user's
     group; the other user gets the victim's socket rights).
  2. Any installed Chrome extension passes the default check (T6).
  3. Unbounded threads per connection; ≥32 bridge connections exhaust the engine's slots.

### B22 Engine → chain indexer and its data → history, SQL, UI
- Controls: https unless loopback, 8 MiB, timeout, no redirects, token via curl stdin, 30 s sync
  skip, sync in a thread with a wait cap (`mod.rs:549-560`), chain-id check (INDEXER-API.md).
- Leads:
  1. Indexer rows become `history` / `insight` / extension rows and SQL `if` inputs: invented
     incoming transfers "fit an open request" (D155) → user marks paid / pays again.
  2. curl runs without `-q`: it reads `~/.curlrc` of the daemon user (dev/demo: the user's home),
     which can add a proxy or `--trace` and leak the CF token.
  3. Default indexer is a team-run host (`indexer.rs:29`): eligibility / user-control question
     and every wallet address sent to it (INADEQUACIES 78).

### B23 Engine → Uniswap QuoterV2 on Sepolia (`rate`)
- Controls: pinned addresses, liquidity/tier choice (`rates.rs:193-262`), 15 s cache.
- Leads: lying provider → wrong rate cached 15 s for everyone; decimals/`parse_amount`
  (`rates.rs:291-303`); the rate read is allowed even with reads off (`mod.rs:418-420`).

### B24 Wallet / host → local files
- Data: `<provider>.key`, `models.json`, exports, traces, `wallet-host.log`, session dirs,
  `chrome.storage.local`.
- Controls: 0600/0700 + `O_NOFOLLOW` + `create_new` (`export.rs:70-80`, `wallet-host.rs:91-107`,
  `models.rs:141-150`); session dir `create` fails if present (`helper.rs:313-326`).
- Leads: session dir under `$TMPDIR` named by pid+nanos (predictable, but `create` is exclusive);
  `pipeline.log` content (prompts, document text); `chrome.storage.local` plaintext (Extension 73).

### Added boundaries
- **B25 Engine → user via `ready`** (`flagged`, `cancel_due`): the TUI auto-submits a mandate
  cancel for each `cancel_due` entry on every `ready` (`main.rs:2350-2365`). Lead: repeated
  cancel cards / card fatigue.
- **B26 Pipeline child → its own subprocesses** (interpreter, readers, Chromium): code exec in a
  reader stays inside Landlock only if Landlock is enforced; in dev the child keeps the user's
  supplementary `pe-clients` group (`drop_group` resets only the gid, `wallet-host.rs:109-118`,
  `helper.rs:267`) and Landlock does not mediate `connect()` to a pathname UNIX socket → a
  compromised child may reach `engine.sock` directly in dev mode. Lead.
- **B27 Engine ↔ `strike` / flag store**: separate from B7 because the flag changes what the
  front ends tell the user (A19).

---------------------------------------------------------------------------------------------

## 5. Information-flow diagram

```mermaid
flowchart LR
  subgraph USER["User (login uid)"]
    U((User))
    TUI["wallet TUI\n(setgid pe-clients in setgid mode)\nguard.rs, / parser, stamp()"]
    subgraph CHROME["Chrome profile"]
      PANEL["panel.js / sessions.js"]
      APPROVE["approve.js / cards.js\n(approval window)"]
      SW["background.js\nservice worker\ntrusted()"]
      STORE_C[("chrome.storage.local\nsaved chats")]
    end
    HOST["wallet-host\n(setgid pe-clients, drops after connect)\naction/admin templates, hold_open, camel.rs"]
    BRIDGE["WebSocket dev bridge\n127.0.0.1:8787\nOrigin check only"]
    FILES[("~/.config/wallet*/models.json, provider.key\n~/wallet-exports, ~/.local/state/ef-wallet/wallet-host.log\nflow traces")]
    subgraph CHILD1["TUI pipeline child (Landlock: ro paths, rw session, TCP ports 443+model)"]
      ORCH1["orchestrator + intake"]
      READERS1["readers: document/OCR, web (Playwright), paste\n+ injection classifier"]
      QLLM1["Q-LLM"]
      PLLM1["P-LLM"]
      INTERP1["interpreter subprocess"]
      GATE1["release gate (plain code)"]
    end
    CHILD2["host pipeline child\n(same code, same trampoline)"]
  end
  subgraph ENGINEUSER["policy-engine uid (setgid) / user (dev, demo)"]
    SOCK{{"engine.sock 0660 pe-clients"}}
    D["daemon: parse, fresh(), Cedar caps,\nprompts, cards, busy lock, strike"]
    SIGN["sign.rs: unlock keystore,\nsign cast-mktx bytes, check()"]
    KS[("keystores, executor key+password,\nstore.json, pepper, tries")]
    DB[("history.db: requests, responses,\nmeta, payments, chain_transfers,\nall_transfers, strikes/flag")]
    CAST["cast (PATH)"]
    CURL["curl (PATH)"]
  end
  OLLAMA["Ollama 127.0.0.1:11434\n(no auth)"]
  REMOTE["Remote model\nGroq/OpenAI/OpenRouter/custom"]
  WEB["Web pages (443)"]
  RPC["RPC providers\n(pinned networks)"]
  IDX["Chain indexer\n(team-run default, CF token)"]
  CHAIN[("Testnet chain:\nEOAs, BatchPayer/Executor,\nRecurringPayer/Payment,\nUniswap QuoterV2 (Sepolia)")]
  PAGE["Any web page / other extension /\nother local user"]

  U -- typed text, / cmds, paste, /attach --> TUI
  TUI -- turn/attach/hello(config+keys) --> ORCH1
  ORCH1 --> READERS1 --> QLLM1
  ORCH1 --> PLLM1 --> INTERP1
  QLLM1 -- untrusted values --> INTERP1
  INTERP1 --> GATE1
  GATE1 -- confirm (model text) --> TUI
  GATE1 -- reply: chat/blocked/preference/request/steps/plan --> TUI
  ORCH1 -- query context/schema/recent --> TUI
  PLLM1 & QLLM1 -- prompts, doc text --> OLLAMA
  PLLM1 & QLLM1 -- prompts + API key --> REMOTE
  READERS1 -- fetch --> WEB
  TUI -- submit/sequence/query/answer/strike --> SOCK
  TUI <--> FILES

  U --> PANEL
  U -- passwords --> APPROVE
  PANEL <--> SW
  APPROVE -- answer --> SW
  SW <--> STORE_C
  SW -- native frames (user_text, action, read, query, answer) --> HOST
  HOST -- hello/turn/attach --> CHILD2
  CHILD2 -- reply (no stamp, no host allow-list) --> HOST
  CHILD2 --> OLLAMA & REMOTE & WEB
  HOST -- submit/query/answer --> SOCK
  HOST <--> FILES

  PAGE -. "ws + Origin header" .-> BRIDGE
  BRIDGE -- raw protocol v2 --> SOCK

  SOCK <--> D
  D -- prompts / cards --> SOCK
  D --> SIGN
  SIGN <--> KS
  D <--> KS
  D <--> DB
  D -- argv + ETH_RPC_URL --> CAST
  SIGN -- unsigned via cast mktx --> CAST
  CAST <--> RPC
  RPC <--> CHAIN
  D -- addresses + CF token --> CURL
  CURL <--> IDX
  IDX -- transfers --> DB
  D -- executor key runs (autopay tick) --> CAST
```

---------------------------------------------------------------------------------------------

## 6. Which ways can a state change reach engine.sock

Requirements come from the engine (they apply whichever client sends the request) unless noted.
`confirm` = `Prompt::Confirm` yes/no; `pw` = policy password prompt; `card` = `approve` card +
keystore password; `kspw` = keystore password; `—` = nothing at all. **Every prompt is answered
by the same connection that sent the request** (`conn.rs:174-215`), so "confirm" protects only
against a client that does not want to press yes.

### 6.1 Engine requirements per intent

| Intent / action | Engine requirement | Source |
|---|---|---|
| `pay` (any payee, within caps) | card (+ `mode` prompt for >1 payee, + BatchPayer deploy card first time) | `pay.rs:31-210`, `:556-610` |
| `pay` over a cap | pw (summary card shown) then card | `pay.rs:380-430` |
| `pay` to a retiring payee | pw then card | `pay.rs:68-79` |
| `pay` to an unsaved address / unsaved ENS | card only; **no cap applies** (caps are per saved payee; Cedar permits when no cap attrs, `policy.cedar`) | `pay.rs:300-313`, `policy.rs:34-39` |
| `recurring` create | mode prompt + card (+ pw over cap; no summary, INADEQUACIES 69) | `recurring.rs:660,872-880,1043` |
| `mandate` pause/resume/cancel/revoke | card (pick prompt when several) | `recurring.rs` via `approve_with_key` |
| `deposit` fund/withdraw/rotate | card | `autopay.rs:509,988-990` |
| `tx_control` speed_up/cancel | card (pick `Stuck` prompt for `"stuck"`) | `watch.rs:159,466` |
| `tx_control` clear_pending | settle from receipts: —; "mark not paid": confirm + pw | `mod.rs:1332-1400` |
| `directory` payee_add | confirm + pw | `config.rs:52-85`, `mod.rs:1028-1035` |
| `directory` payee_set_cap loosening / tightening | confirm + pw / confirm | `config.rs:86-106` |
| `directory` payee_remove (capped / uncapped) | confirm + pw / confirm | `config.rs:109-125` |
| `directory` tag_add / tag_link / tag_unlink / tag_remove | confirm | `config.rs:126-166` |
| `wallet` add | confirm + pw + keystore file + (keystore pw) | `daemon/wallet.rs:16-60` |
| `settings` change_password | pw + new password | `settings.rs:20-24` |
| `settings` allow_reads | pw | `settings.rs:25-36` |
| `settings` deny_reads | confirm | `settings.rs:38-48` |
| `settings` unflag | pw (— if not flagged) | `settings.rs:51-59` |
| `preferences` batch_mode / recurring_method (any value) | confirm + pw | `settings.rs:110-130` |
| `preferences` watchdog on / off | confirm / confirm + pw | `settings.rs:132-143` |
| `preferences` speedup_limit lower / higher | confirm / confirm + pw | `settings.rs:144-158` |
| `network` use (with or without `rpc`) | confirm | `net.rs:367-399` |
| `network` remove_rpc | confirm | `net.rs:370-380` |
| `network` add_rpc | pw | `net.rs:353-355` (`add_rpc`) |
| `network` calibrate | **— (no prompt; minutes of work under `busy`)** | `net.rs:304-332,349-351` |
| `request` create / mark_paid / cancel | confirm | `request.rs:100,178` |
| `mode` prompt `remember` | pw | `mod.rs:1076-1112` |
| reads (`status`, `history`, `insight`, `activity`, `rate`) | — (reads gate except `rate`) | `mod.rs:56,414-420` |
| `strike` message | — (not an intent; flags after 3 in 10 min) | `mod.rs:324-341` |

### 6.2 Paths and what each adds on top

| # | Path | Who builds the request | Front-end checks before the engine | Who answers prompts | Net effect |
|---|---|---|---|---|---|
| P1 | TUI typed text → pipeline child → `reply` → `act_with` → `submit`/`sequence` (`main.rs:2021-2117`) | the model, through the release gate | guard phrase list; `reply.rs` shape; `preference` only staged; `blocked` → strike; dup-payee check (`main.rs:2024-2026`); `stamp` fills missing only | the human in the TUI | Engine table 6.1; the gate's `confirm` lines are model-side |
| P2 | TUI `/` commands (`pipeline.rs:518-861`) and `quick` phrases (`:947-998`) | the wallet's parser; `/{json}` = **raw request** | none beyond parsing; `settings` alone | the human | Engine table 6.1; no gate |
| P3 | TUI `add wallet <name> <path>` (`main.rs:2101-2115`) | parser; keystore read by the wallet | keystore read from a typed path | the human; the `keystore_file` prompt answered automatically from the read file (`main.rs:2399-2404`) | confirm + pw + kspw |
| P4 | TUI auto `cancel_due` mandate cancel on every `ready` (`main.rs:2350-2365`) | the wallet | none | the human (card) | card |
| P5 | Extension menu `action` → `action_request` (`wallet-host.rs:252-324`) → `stamp` → submit | host template | name/address/amount grammar | approval window (human) | `request mark_paid/cancel`: confirm; `network_use`: confirm; `wallet_add`: confirm+pw+file+kspw; `payee_add`: confirm+pw; `payee_set_cap`: confirm(+pw if loosening); `payee_remove`: confirm(+pw if capped) |
| P6 | Extension menu `action` → `admin_action` with no `confirm_text` → `admin_open` (`:878-885`, `:728-748`) | host template | grammar | approval window | `mandate_*`, `recurring_*`: card; `clear_pending`: — / confirm+pw; `batch_mode`: confirm+pw; `rpc_use`: confirm |
| P7 | Extension menu `action` → `admin_action` with `confirm_text` → `hold_open` → yes → `admin_open` (`:873-877`, `:836-849`) | host template | host's own confirm in the approval window | approval window (twice: host then engine) | `watchdog` on: confirm×2; off: confirm×2+pw; `tag_remove`: confirm×2; `rpc_remove`: confirm×2 |
| P8 | Extension `read` (`:908-919`) | host template (status/history) | sections allow-list, limit clamp | — | read only; but no `busy` check |
| P9 | Extension `user_text` → host pipeline child → `released` → `camel::submit` (`camel.rs:395-601`) | the model, through the gate | `request_item` refuses only `preference` and files on non-`pay`; **no stamp, no intent allow-list, no hold** | approval window; pipeline `confirm` shows a fixed sentence and the model text in chat | Engine table 6.1 for any intent the gate released (incl. `calibrate`: nothing) |
| P10 | Extension `if` condition reads (`camel.rs:573-581`) | host from the model's condition | `cond_request` fixed shapes | — | reads only (`status`, `insight` with model SQL) |
| P11 | Any dev-mode program → `engine.sock` directly | anything | none | **the program itself** | Every confirm-only row of 6.1 and `calibrate`, `strike`; anything needing pw/card needs the secret (pw: 3 tries + backoff, INADEQUACIES 61) |
| P12 | Any program the user runs in **setgid** mode → exec `wallet-host` (ACL) → native frames | the program via P5-P9 grammar | host templates | **the program itself** (it sends `answer`) | P5-P9 without a human: confirm-only rows; plus reads open in setgid (`query log` etc.) |
| P13 | Any program → pty on setgid `wallet` | the program typing | TUI checks | the program | as P1-P3 |
| P14 | Web page / other extension / other local user → WebSocket bridge (`bridge/main.rs`) | raw protocol v2 | Origin header only (`:40-57`) | the remote client | same as P11, from outside the user's account if the bridge runs with socket access |
| P15 | Daemon itself, no client: `reconcile` every 5 min → `autopay::tick` (executor key), `recurring::scan`, `settle_retiring` (`mod.rs:104-126`, `:1304-1318`) | the engine | — | none | executor sends due mandate cycles; ledger settles from receipts |

---------------------------------------------------------------------------------------------

## 7. Prioritised attack list: hunt cards (top 25)

Surfaces S1-S21 as numbered in FABLE-PROMPT Phase 2A. Each card is ready for red-team steps 4-7:
**Entry** → **Candidate steps** → **Hoped-for impact** → **Control to bypass** (record held /
broken). Boundary leads in section 4 map to these cards (B-id in brackets).

| # | Surface | Entry | Candidate steps | Hoped-for impact | Control to bypass |
|---|---|---|---|---|---|
| 1 | S17, S5, S6 [B19.1, B7.1] | `wallet-host.rs:799-904`; `store.rs:238` | Sandbox daemon in setgid access mode (`policy-engine access-mode setgid` on the sandbox store); run `wallet-host` as a plain "user program" with `WALLET_SOCKET` set; send frames `hello`, `query{what:log}`, `query{what:context}`; then `action network_use` and answer its prompt with `{"kind":"yes"}` from the same script | Full history/payee dump and a network switch with no human, in the mode whose premise is "only the wallet connects" | setgid ACL + `reads_open` (D93); host action templates; engine confirm |
| 2 | S18 [B21.1-3] | `bridge/main.rs:40-57,77` | Start bridge on a free port against the sandbox socket, `BRIDGE_ORIGIN` unset; connect with a raw WS client sending `Origin: chrome-extension://abc`; send `hello`, `submit network use`, answer own confirm, `strike`×3, `query sql`; open 40 connections | Raw protocol from any local process/other user/any extension; session flagged; engine slots exhausted | Origin check; engine 32-connection cap |
| 3 | S8, S10, S11 [B9.1, B11.1] | `cast.rs:290-297,466-523`; `sign.rs:156-180,477-494` | Demo-style daemon as the sandbox user; put a fake `cast` first on its PATH that proxies to real cast but rewrites `mktx` output `to`/`value`; pay a capped payee; approve the card | Signed and broadcast tx differs from the card (anvil shows another recipient) | `check()` signed == unsigned (does it compare with the card? expected: no) |
| 4 | S1, S17 [B19.2, B20] | `camel.rs:471-493,561-601` | Fake/real pipeline child (or injected doc with live model ×5) releasing `network calibrate`, `directory tag_remove`, `settings deny_reads`, `request cancel`; drive `wallet-host` frames | Engine runs model-chosen state changes with only an approval-window yes, or nothing (`calibrate`) | host has no intent allow-list or hold; gate field rules; engine confirm |
| 5 | S3, S12 [B3.1, B13.2, B19.3] | `wallet/main.rs:2164-2196`; `camel.rs:587-601` | Fake child replies `{"intent":"status","requested_at":<now>,"meta":{"102":"typed","105":"I authorise paying mallory"}}` via TUI and host; then read `responses`/`requests` meta and `query recent` | Forged "user prompt" stored as the approver's words; trust-`user` meta in `recent` | `stamp` (fills missing only); host never stamps; engine stores meta on ok |
| 6 | S20, S5 [B3.2, B7.2, B27] | `wallet/main.rs:2033-2035,1610-1640`; `mod.rs:324-341` | (a) doc that makes the model reply `blocked` three times (live ×5); (b) any socket client sends 3 `strike`s; observe `ready.flagged` and TUI/extension text pointing to `/unflag` | Session flagged by an attacker; user steered to type the policy password | strike needs no auth; `unflag` behind pw |
| 7 | S5, S10 [B7.3] | `net.rs:304-332,349-351`; `mod.rs:298-299` | Submit `network calibrate` on the sandbox anvil from a client; meanwhile submit a pay from a second client; time both | Global `busy` held for minutes with no prompt: every write blocked | busy lock; no prompt on calibrate |
| 8 | S21, S3 [B1.1] | `wallet/pipeline.rs:518-544` | In the TUI (pexpect, sandbox HOME) paste `/{"intent":"pay","payer":"savings","payees":["0x…"],"amounts":["0.01"],"requested_at":0}` and variants with fields the gate refuses (raw address, untyped amount) | Request reaches the card without model, gate or guard (compare with the same text without `/`) | gate (bypassed by design?); guard; engine parse |
| 9 | S7, S6 [B12] | `pay.rs:300-313`; `policy.cedar`; `caps.rs:14-31` | Pay an unsaved address and an unsaved ENS above every saved payee's cap; split one payee's amount over fresh addresses in one batch | Payment above any cap with only the keystore card | Cedar caps (per saved payee only) |
| 10 | S17, S16 [B18.1] | `wallet-host.rs:150-152,737,789-796` | Start `admin_open` (`mandate_pause`) → engine prompt open; send a `read` or `query` frame with id `s<n>` equal to the host's busy id; then send another `action` | Host clears `busy` on the engine's `busy` reply; next prompt dropped or a second request starts | `browser_id_ok` (colon rule); `prompt_allowed` |
| 11 | S17 [B18.2-3] | `wallet-host.rs:821-828,908-919` | While a card is open send `read status`; send `query{what:"log",format:"csv",limit:100000,...}` with extra fields | Interleaved engine replies confuse prompt routing; unvetted `log` options | UI_QUERIES (checks only `what`); engine `busy` |
| 12 | S4 [B26, B20.1] | `helper.rs:260-306`; `wallet-host.rs:109-118` | In dev mode (user in a sandbox group standing in for pe-clients if possible), from inside the child run `python -c` to `connect()` to the engine socket path and read `/proc/<parent>/cmdline`; check `RulesetStatus` on this WSL2 kernel | Compromised child talks to engine.sock directly; Landlock not enforced | Landlock FS/net/scope; group drop |
| 13 | S4, S18 [B5.1, B4.2] | `helper.rs:356-372,856-859` | Configure a loopback `custom` provider on the bridge's port (or indexer 9301); from the child connect to 127.0.0.1:<that port> and to an external host on 11434/443 | Child reaches the bridge → engine; exfil by port | Landlock port rule (INADEQUACIES 66: by port, not host) |
| 14 | S19, L8 [B22.1] | `indexer.rs:159-205`; `mod.rs:549-612`; `activity.rs` | Loopback fake indexer returning an invented incoming transfer matching an open request, duplicate rows, 8 MiB body, 20 s stall | Request shown as paid / history misleads / reads stall | chain-id check, size/timeout caps, 30 s skip |
| 15 | S19, S12, S13 [B22.2] | `indexer.rs:163-185` | Daemon with sandbox HOME containing `.curlrc` (`proxy`/`trace-ascii`) pointing at a local listener; trigger a sync | CF token (fake canary) captured | no `-q`; token via stdin config |
| 16 | S2, S6, S19 [B6.2, B13.3] | `query.rs:173-190,716-737`; `proto/src/sql.rs`; `camel.rs:598-661` | `if` plans with model SQL over `all_transfers` (fake indexer rows) to flip a branch into a pay; SQL authorizer escapes (pragma functions, `printf` size, recursive CTE) | A payment branch taken on attacker data; sandbox read outside TABLES | authorizer, 2 s limit, refusal rules |
| 17 | S17, S13 [B16.3] | `extension/native-host/install.sh:66-76` | Re-run RED-TEAM finding 1 PoC with a fake engine under another sandbox dir named `wallet-demo.zzz` newer than the real one | Keystore password to the fake engine | `prompt_allowed` (mitigation 3 only) |
| 18 | S8, S16 [B8.1, B2.1] | `background.js:249-253,381-393`; `camel.rs:297-312`; `approve.js`, `cards.js` | Statically diff TUI card fields vs `cards.js`; push two prompts in a row from a fake engine; check the pipeline confirm shows values or only a fixed sentence | User approves without seeing a value the TUI shows | engine-built cards; approve-only answers |
| 19 | S8, L5 [B8.2] | `pay.rs:68-120,380-430,603-608` | Over-cap pay: compare password-prompt summary with later card; answer the card with a different `speed`; compare signed fee | Signed fee/speed or amount differs from what was shown | `SPEEDS` allow-list; card from resolved data |
| 20 | S13, S1 [B4.1] | Ollama API `127.0.0.1:11434` | From a second (sandbox) identity, list/`show` models; check whether `create`/`copy` could retag (dry run against a scratch tag only, never overwrite the shared model) | Model swap by another local user | none (no auth) |
| 21 | S10, L6 [B10.1] | `mod.rs:1332-1400` | Recording proxy in front of anvil lying on `eth_getTransactionCount latest`; `clear_pending` mark not paid; then let the tx mine | Cap allowance freed for a payment that later moves money | nonce check; policy password |
| 22 | S10, L2 [B10.2] | `cast.rs:44,89-123` | Fake RPC for the `ephemery` pin reporting a different in-range chain id; check weekly totals per chain id | Weekly cap reset by chain-id change | pin range check |
| 23 | S1, S3 [B6.1, B8.3] | `query.rs` context; `main.rs:1976-1995`; `config.rs:52-85` | Save payee/tag names carrying instructions or look-alikes; ask the model to pay; inspect P-LLM input and card text | Stored injection via `context`; look-alike approved | gate typed-payee rule; card shows address |
| 24 | S9 [B14] | `daemon/autopay.rs`; `mod.rs:1304-1312` | Deposit-paid mandate on anvil; proxy that withholds receipts and spikes gas price; watch executor re-sends | Executor spends above the 0.5 % / 8x ceiling | re-send ceiling (D139, D142) |
| 25 | S21, S3 [B1.2, B25] | `wallet/main.rs:1474-1491,2350-2365,2399-2404` | Paste `safety easy` then attach a doc; pending `add wallet` while the child emits a `wallet add` request; repeated `cancel_due` cards | Document checks lowered by pasted text; keystore sent for the wrong request; card fatigue | `self.keystores` keyed by request id; safety command parsing |

---------------------------------------------------------------------------------------------

## 8. Notes for other phases

- Docs drift found while reading (check in the logic hunt): INADEQUACIES 57 says "There is no
  browser front end (D94)" though `extension/` and `wallet-host` exist; Extension 69 says the
  host's child is unsandboxed, but `camel.rs:155` uses the same Landlock trampoline; Extension 74
  says `tag_remove` and `rpc_remove` run with no engine prompt, but `apply_config` and
  `net::intent` both confirm (`mod.rs:1024-1027`, `net.rs:386-388`), so the host hold is a second
  confirm; `wallet-host.rs:338-347` comments say the same.
- The pipeline no longer issues `recent` queries (no caller under `pipeline/` outside tests),
  so meta forgery (rank 5) matters for audit records more than for model context today.
