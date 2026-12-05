# Features

What the wallet does today, what is a stand-in, and what is only declared. One table per area. Update a row in the same commit as the change (updating-docs skill).

| Status | Meaning |
|---|---|
| **Live** | Built and enforced by the policy engine daemon |
| **Stub** | Works, but stands in for the real component |
| **Declared** | The intent or field is in the contract ([PIPELINE-OUTPUT.md](PIPELINE-OUTPUT.md)); the engine validates it and answers `unsupported` (D91). Building it touches only the engine |
| **Branch** | Built on a branch, not merged yet |
| **Planned** | Agreed, not built |

## Terminal wallet

| Feature | Status | Where | Notes |
|---|---|---|---|
| Garuda Home and Chat | Live | `wallet/src/{main,home,look}.rs` | Charcoal surfaces, a shared installer wordmark that transitions into Chat, and a full-height transaction card beside the conversation (D210) |
| Preferences and privacy levels | Live | F6, `/prefs` | Guided Local and Remote setup, a payment card, and Regular, Enhanced or Maximum privacy (D210) |
| Assistant reads | Live | Preferences, `/allow reads`, `/deny reads` | On by default. Off blocks assistant reads while the wallet can still show history and Home stats (D210) |
| Payment review and compact history | Live | Approval and override cards, right panel, `/history` | Exact Sending totals, hover details, cap percentages, tag picker, and history rows that fit the chat width (D210) |
| Mouse controls and card layout | Live | Wallet cards, menus and composer | Aligned continuation lines, visible buttons with hover feedback, and scrollable card details with actions kept in view (D211) |
| Detach one file, Esc cancels a request | Live | Ctrl+O popup rows, `/detach <$docN or name>`, Esc while working | Remove any attached file and keep the rest. Esc cancels a request before the pipeline replies (never a payment card) by restarting the pipeline; attached files are re-checked and kept, the chat memory is not (D249, pipeline D142) |
| File paths suggested as you type | Live | Ctrl+O popup, the prompt box after `/attach` or a `~/`, `./`, `../` or absolute path | A scrollable list of matching paths: ↑/↓ choose, Tab fills in, a folder opens, Esc hides it (D250) |
| Copy draft text | Live | Terminal Ask box | Drag across the visible draft and release to copy it (D253). |

## Payments

| Feature | Status | Where | Notes |
|---|---|---|---|
| Pay one payee | Live | `pay` intent; `engine/src/daemon/pay.rs` | Card, keystore password, signed in the daemon (D74) |
| Simulation before signing | Live | `engine/src/daemon/simulate.rs`; policy engine D223 | A payment's exact transactions run on the network's own node (`eth_simulateV1`) before the card and again after the password. The card shows what would move; anything the request didn't ask for (another recipient, another amount, an approval) is refused by the Cedar rule `simulation-mismatch`, which no password overrides. `pay` only for now (ISSUES I58); a node that can't simulate is named on the card |
| Stronger keystores, private key files | Live | `engine/src/daemon/sign.rs`; policy engine D225 | The engine keeps wallets' keystores at scrypt n = 2^18 (Foundry writes 2^13), re-encrypting on the first card; it signs only from a key file no other user can read or swap (`key_file_unsafe`) |
| Lock a wallet, move everything out | Live | `lock wallet`, `unlock wallet`, `move out of`; `daemon/moveout.rs`; policy engine D226 | A locked wallet signs nothing (Cedar rule `wallet-locked`, scheduled payments too); unlocking takes the policy password. Moving out sends a locked wallet's ETH, USDC and USDT to another of your wallets and removes its EIP-7702 delegation, on one simulated card |
| Ledger hardware wallet | Live (pay) | `add ledger <name>`; `daemon/ledger.rs`; policy engine D227 | The key stays on the device: the engine sends each transaction over USB, you read and confirm it on the Ledger. Payments only for now (ISSUES I59) |
| Pay several payees in one request | Live | `pay` with lists of up to 100; `daemon/batch.rs` | Batching modes A, B, B.1, B.2 through the payer's BatchPayer (D81), in the saved mode, one chunk per run (no chunk splitting, I38) |
| Repeat a wallet payment from history | Live | “Repeat my last payment” or “repeat payment #2” for the second most recent | Shows every recipient, amount, asset, and prior status for confirmation. The new payment still goes through the normal approval. |
| Per-payee caps, weekly caps, policy-password override | Live | `caps.rs`, `policy.rs`, Cedar | Weekly caps are per chain ID. The password is 4+ characters, hashed with a pepper (D104) |
| Attachments (invoices) | Live | `submit.attachments` | Stored by content after approval (D79) |
| Stuck payment watchdog, speed up, cancel | Live | `daemon/watch.rs`; typed commands | D83 |
| Watchdog on or off | Live | `preferences` `watchdog`; typed `watchdog` | Off needs the policy password (D83, D90); off still reports stuck payments (D142) |
| Speed-up limit | Live | `preferences` `speedup_limit`; typed `speedup limit`; Preferences card | Economy, normal or express (2x, 4x, 8x the first fee); raising needs the policy password; cancels are never capped (D142) |
| Gas estimate per option on the batching-mode prompt | Live | `daemon/batch.rs` `estimates`; `ModeOption.estimate` | Separate payments from preflight, the batch live against the BatchPayer; before the BatchPayer exists, its deploy live and the batch from the saved gas profile, or on the card (D133) |
| Batching mode, recurring method | Live | `preferences` `batch_mode`, `recurring_method`; typed `batch mode`, `recurring method` | A, B, B.1, B.2; policy password to save a default (D81, D127, D135) |
| Settle pending payments, clear stuck ones | Live | Background pass every 5 min; `tx_control` `clear_pending`; typed `clear pending` | Marking one not paid needs the policy password (D77, D82) |
| Speed up or cancel from a prompt | Live | `tx_control` intent, `target: "stuck"` or a hash; typed `speed up`, `cancel`; extension wallet controls | A hash only through a typed command or the extension's controls: the pipeline's secret scan drops a chat message holding 64 hex characters (D135) |
| Pay in USDC or USDT | Live | `pay.assets[]`; typed `pay vinay 5 usdc` | Sepolia (Circle's test USDC, Aave's test USDT) and anvil (a mock token each); one transaction per payment; caps in ETH, USDC and USDT set together (D186, D187, D188). Recurring and batching in a token: `docs/TOBEADDED.md` |
| Ask someone to pay you | Live | `request` intent; `daemon/request.rs` | Confirm card, then a stored request and an EIP-681 link (D102) |
| See transfers on chain, including ones not in history | Live (Ephemery) | `activity` intent; `history` and `insight` include them; `daemon/activity.rs`, `daemon/indexer.rs`, `chain_transfers` (schema v10) | Fetched from the Ephemery chain indexer and stored; history lists them with the wallet's own payments; marks which open request an incoming transfer fits (D145, D147) |
| See, mark paid and cancel payment requests | Live | `status` section `requests`; `request` with `action: "mark_paid"` or `"cancel"` | Paid is the user's word: the chain isn't checked (INADEQUACIES #59) |
| Stale-request refusal | Live | `requested_at`; `daemon/mod.rs` | Over 10 min old or 60 s ahead: `stale` |
| Payment summaries in a sentence | Live | `summary` on `txs[]` and history rows; `log::summary` | Fixed templates, no model (D95); with the weekly cap left after a payment |

## Recurring payments

| Feature | Status | Where | Notes |
|---|---|---|---|
| One or several recurring payments, collected by payees (EIP-7702) | Live | `recurring` intent; `daemon/recurring.rs` | D85 |
| One or several recurring payments, paid from a deposit | Live | `recurring` with `method: "batch_payer"`; `daemon/autopay.rs` | Executor key, D87, D88 |
| Asks for a recurring cap the user didn't give | Live | `pllm/planner.py` `needs_cap_question`; prompt rule 21 | The pipeline asks one question in chat instead of setting the cap to the amount (pipeline D144) |
| Pause, resume, cancel, revoke | Live | `mandate` intent, by payee name, address, ENS name or `#<id>`; typed commands by `#<id>` | Several matches: the user picks (D135) |
| Fund or withdraw the deposit, rotate the executor key | Live | `deposit` intent (`fund`, `withdraw`, `rotate`) | D87, D88, D135 |
| Tags on recurring payments | Declared | `recurring.tags[]` | INADEQUACIES #55 |

## Payees, allow-list and caps

| Feature | Status | Where | Notes |
|---|---|---|---|
| Add or remove a payee | Live | `directory` `payee_add`, `payee_remove` | Policy password (D69, D71) |
| Pay or save a payee by ENS name | Live | `payees[]` and `payee_add.ens`; `ens.rs` | ASCII `.eth` only (INADEQUACIES #63); looked up on Sepolia only; a saved one keeps its address (D106) |
| Add a wallet from a prompt | Live | `wallet` intent; `daemon/wallet.rs` | Only the name comes from the prompt; the user picks the keystore file. The engine never creates a wallet (D105) |
| View caps and cap left this week | Live | `status` (`caps.weekly_left_eth`), `query caps` | |
| Change a payee's caps | Live | `directory` `payee_set_cap` | Password when loosening |
| Rename a payee | Declared | `directory` `payee_rename` | |
| Wallet-wide limits | Live | `directory` `wallet_set_cap`; typed `set wallet <name> weekly limit …`; `daemon/pay.rs` `add_wallet_week` | Per payment and weekly, in ETH, USDC and USDT together, over everything the wallet sends to anyone, one-off addresses included; a request's earlier payments and live mandates count; raising or removing needs the policy password (D205) |
| Rule for unsaved payees | Live | `preferences` `unsaved_payees`; typed `unsaved payees allow\|password\|block`; Preferences card; extension Settings | `allow` (default), `password`, or `block` (saved payees only, no override); towards allow needs the policy password (D206) |
| Cool-off for new payees | Live | `preferences` `payee_cooloff_hours`; typed `payee cooloff <hours>`; Preferences card; extension Settings | Off by default; paying a payee saved more recently needs the policy password (D207) |
| Policy decisions recorded and explained | Live | `policy_decisions` (schema v12), `query tx`, `query policy`, `/policy`, the card's "Checked by policy" line | Named Cedar rules (`@id`); the password prompt lists which rules a payment hit (D204) |
| Proofs about the policy | Live (CI) | `policy-engine/verify`, CI job `policy-proofs` | Cedar's symbolic compiler and cvc5: no rule errors; nothing over a cap or limit without the password; `block` is final; never looser than before (D208) |

## Tags

| Feature | Status | Where | Notes |
|---|---|---|---|
| Tag suggested per payment, decided on the card | Live | `pay.tags[]`; `daemon/tags.rs` | Linked tag, else suggestion, else `uncategorized`; editable on the card (D91) |
| Link a payee to a tag | Live | On the card, or `directory` `tag_link` / `tag_unlink` | |
| Add a tag | Live | `directory` `tag_add`, or a new name on the card | |
| Hide a tag | Live | `directory` `tag_remove` | D135 |
| Rename a tag | Declared | `directory` `tag_rename` | |

## Reads and insights

| Feature | Status | Where | Notes |
|---|---|---|---|
| Wallet status (wallets and balances, caps, mandates, deposits, pending, settings, tags, payees, requests) | Live | `status` intent; `query::status` | Sections selectable |
| Payment history with filters | Live | `history` intent, `query log` | The daemon writes a row for every payment, batches and collected cycles included (D81, D86) |
| Export history to CSV or JSON | Live | `query log` `format: csv \| json`; `log::csv`; typed `export history` and `/export` in the wallet (`wallet/src/export.rs`) | The engine writes the CSV; the wallet saves a new `0600` file in `~/wallet-exports`. At most 1000 rows per export, `truncated` when more match (D132) |
| Questions answered with SQL | Live | `insight` intent, `query sql` | Read-only sandbox; rows never go back to the model |
| Grounding for the model | Live | `query context` | Names only |
| Recent prompts and their metadata | Live | `query recent` | `user`-trust meta only |
| Recent results back to the model | Declared | `query recent` with `results: true` | Waits for local inference or zkAPI billing |
| Request log with metadata IDs | Live | `requests`, `request_meta` tables | PIPELINE-OUTPUT section 9 |
| Side panel: the card or the latest payments beside the chat | Live | `wallet/src/panel.rs` | From 100 columns; history only while reads are on (D84) |
| Receipts, node errors and engine answers kept | Live | `receipts`, `node_errors`, `responses` tables; `query tx`, `log --tx`, `query responses`, the wallet's `responses` | Receipts and errors shown as engine-written sentences; raw JSON for `insight` (D103) |

## Rates and swaps

In the browser extension, ask “How much USDC is 0.01 ETH worth?” The market reference card shows the input, estimated output, rate, source and fetch time.

**Payments → Payment defaults** shows the saved batching mode and recurring method. **Privacy** applies the Tor settings together and selects zkAPI in Maximum mode. The engine owns both payment defaults and Chain Tor. The native host saves Model Tor for remote model calls.

Browser setup includes wallet and network, model forms and Filtering, and a dedicated Privacy step. Filtering is also visible in Settings. Privacy applies routing changes after the user previews a mode and selects Apply.

| Feature | Status | Where | Notes |
|---|---|---|---|
| Exchange rate | Live | `/rate <base> <quote> [amount]`, `rate` intent, `engine/src/daemon/market.rs` | ETH, USDC and USDT on any supported testnet. Market reference from Kraken USD tickers, cached for 15 s (D247). |
| Swap | Declared | `swap` intent | Planned: SwapRouter02 on Sepolia, signed in the daemon, slippage setting |

## Networks and RPC

| Feature | Status | Where | Notes |
|---|---|---|---|
| Sepolia and anvil | Live | `cast.rs` | Pinned |
| Ephemery and Hoodi | Live | `cast::PINS` (D92) | Ephemery's chain ID is a pinned range that moves at each reset (INADEQUACIES #56) |
| RPC providers: presets plus the user's, switching provider and network | Live | `daemon/net.rs`; typed `network`, `rpc add/use/remove`, `rpcs` | Chain ID checked when added, switched to and before every send; adding one needs the policy password |
| Switching network from a prompt | Live | `network` intent | A confirm; `add_rpc` asks for the policy password. Not a sequence step |
| Network and provider in reads | Live | `status` `settings`, `query context` | |

## Access and safety

Tor for remote chain traffic and normal remote model calls is controlled in wallet Preferences (F6). Turning it off takes the policy password. See [D204](policy-engine/DECISIONS.md#d202-one-tor-preference-for-chain-traffic-and-remote-models-tor-fixes-2026-12-03).

| Feature | Status | Where | Notes |
|---|---|---|---|
| Daemon under its own user, socket for `pe-clients` | Live | `scripts/setup-engine-user.sh` | D72 |
| Setgid wallet, root-owned pipeline install, dev mode | Live | `scripts/setup-engine-user.sh --mode`, `policy-engine access-mode` (D93) | The wallet drops `pe-clients` right after connecting |
| Chrome side panel and approval window | Live | `extension/`; `policy-engine/bridge/src/bin/wallet-host.rs`, `bridge/src/camel.rs`; [EXTENSION-CAMEL.md](policy-engine/EXTENSION-CAMEL.md) | A second front end. Chat thread from engine fields, a separate approval window with the only password fields, tag edits on the card. The host allow-lists browser messages, binds answers to open prompts, stamps `requested_at` and meta, and runs the same `pipeline.serve` child as the wallet, in the same Landlock sandbox (`wallet/src/helper.rs`; Extension D162), with its own Planner and Extractor settings (`wallet-extension/models.json`). Menu buttons send fixed-template `submit` intents; a raw `admin` from the page is refused. Several saved chats with pinning, rename, search and date groups (Extension D152); a step-by-step working indicator from the real stages of a request; Esc cancels a prompt while the pipeline works (D252); light and dark themes. Attach-a-document button (up to 8 files, 600 KB): the pipeline checks and reads the files, and the request the reply maps them to carries them (Extension D151, D162). Record choices use the approval window. The panel tracks pasted text and supports document safety settings, local model fallback, transaction inspection and history export. |
| Extension zkAPI and direct controls | Branch | Privacy and Settings tabs; `bridge/src/zk.rs` | zkAPI uses a separate inference route and quote-based policy-password approval. For first funding, keep the authorized setup terminal open so its management API remains available (D170). The panel also exposes partial recurring deposit withdrawal and session-flag clearing (D171–D172). Connected inference and reserved withdrawal recovery passed on Anvil. |
| Open Chrome wallet from Garuda | Branch | [Local launch guide](policy-engine/EXTENSION-RELEASE.md#open-from-the-local-garuda-site) (D247) | The local demo page opens the installed Chrome wallet. Hosted copies point users to the Chrome Extensions menu. |
| Private unpacked Chrome build | Live | [User guide](policy-engine/EXTENSION-RELEASE.md), `scripts/package-extension.sh --unpacked` (D196) | Chrome loads the extension folder using its manifest key. The companion registers the matching ID on Ubuntu and Windows with Ubuntu WSL.The build can bundle the document classifier. Web and paste features use a separate model. |
| Built-in Anvil network | Branch | [User guide](policy-engine/EXTENSION-RELEASE.md), `ef-wallet-anvil.service` (D241) | The Ubuntu companion ships and starts a loopback-only test chain, including on Windows with Ubuntu WSL. Choose Anvil from the extension network menu. Local balances and chain state persist across clean restarts. |
| Pipeline behind the front end, queries relayed | Live | D94, D110, `wallet/src/helper.rs` | Landlock by port, not host (INADEQUACIES 66) |
| Pipeline-reads gate | Live | `settings` `allow_reads` / `deny_reads`; typed `allow reads` / `deny reads` | `dev` mode only; `setgid` mode answers reads and `ready` reports them on (D93) |
| Daemon pentest fixes | Live | D90 | |
| Command line limited to `daemon`, `password set`, `access-mode` | Live | `engine/src/main.rs` | Everything else goes over `engine.sock` from the wallet (D131) |

## macOS

| Feature | Status | Where | Notes |
|---|---|---|---|
| Wallet, engine and `wallet-host` on macOS | Live | PR #115 (D195) | Built and tested natively on Apple Silicon; the pipeline runs in a Seatbelt sandbox with the Landlock rules; `getpeereid`, `PT_DENY_ATTACH` |
| Garuda for macOS (detection, installation map, install, system setup) | Branch | `installer-mac/` (D195, D252, D263) | Native bundle builder with a build-only command, first wallet registration, optional coding agents and unpacked Chrome extension. Regular and Enhanced, plus Maximum on Apple Silicon with Seatbelt and a bundled zkAPI client. |

## Observability

See the [wallet test findings](WALLET-TEST-FINDINGS.md#telemetry-resource-use-and-tor) for measured telemetry coverage, resource use, and read-only Tor results.

| Feature | Status | Where | Notes |
|---|---|---|---|
| Traces across the wallet, the pipeline and the engine | Live (off by default) | `policy-engine/telemetry/`, `pipeline/core/telemetry.py`; [OBSERVABILITY.md](OBSERVABILITY.md) | `EF_OTEL=1`. One trace per message: the front end's turn, the pipeline's stages and model calls, the engine's prompts, Cedar, chain calls, signing and receipts. In Jaeger (policy-engine D191, pipeline D114) |
| Metrics, dashboards and alerts | Live (off by default) | `observability/` | OTel Collector, Prometheus, Grafana (Overview, Payments and policy, Pipeline and models, Security, Chain); alert rules in Prometheus. `OBS=1 scripts/demo.sh` starts it |
| Content-free telemetry | Live | `policy-engine/telemetry/allowlist.json`, the collector's `redaction` | Only listed names, keys and labels; no addresses, amounts, names, prompts, documents or passwords; loopback collector only |

## Natural language (the pipeline)

| Feature | Status | Where | Notes |
|---|---|---|---|
| Slash commands | Live | `wallet/src/pipeline.rs` | `/help` and autocomplete share the command list. `/balance` reads wallet balances directly. Invalid deposit amounts and history, export, and activity filters produce usage guidance (D138, D224). Plain prompts go to the pipeline (D137). |
| Several requests from one prompt | Live | `Reply::Plan`, `Reply::Sequence` | Plan items share meta 200 |
| If/else in a prompt | Live | `if` plan items; `pipeline::Cond` (pipeline D50, D56) | The front end (the wallet, or `wallet-host` for the extension) reads a balance, cap left or SQL value; the model never sees it |
| The real pipeline (CaMeL P-LLM and Q-LLM, OCR) | Live | `pipeline/serve.py`, the child of the `wallet` or `wallet-host` (pipeline D59, D81) | Sandboxed by Landlock (D110); no CLI of its own |
| Local or remote P-LLM (Planner) and Q-LLM (Extractor) | Live | Preferences card, `models.json` and `<provider>.key`; pipeline D58, D136 | groq, openai, openrouter, ollama or a custom OpenAI-compatible URL; no fallback from the wallet; badge on the status line |
| Getting started list on Home and guided onboarding | Live | `wallet/src/home.rs`, `onboard.rs` (D112, D136) | Models first; fixed questions, natural-language answers; indexers not yet (pipeline I45) |
| Document filtering (Regular / Enhanced / Maximum) | Live | `pipeline/readers/`, `pipeline/injection/doc_model.py`, pipeline D36-D40, D117, D140. The TUI has `/filter` and a Preferences selector (D220). The extension has a Settings selector. | Needs the document model (`uv run python -m pipeline.injection.download` with a Hugging Face token for the private repository, D108) and Tesseract. A payment-change notice is treated as an injection (D117). Each level has its own threshold (D140): on held-out sets Enhanced interrupts 3.4% of clean documents and catches 87.6% of attacked ones, Maximum blocks 4.4% and catches 91.8% (v3.3 on medium: 8.3% and 99.6%, pipeline INADEQUACIES 50). The D140 calibration is pinned to its uploaded revision (pipeline ISSUES I72). |
| Files kept on this machine | Live | `/attach --private <path>`, the lock toggle on a file in the extension; `pipeline/orchestrator/session.py`, `interpreter/job.py`; pipeline D132 | A private file is read only by a local document model, or not at all (`E_DOCUMENT_LOCAL`). When the document model could be remote, the pipeline asks once per other file before its lines may leave the machine |
| External agents (MCP `submit_script` → `wallet --agent`) | Live | `pipeline/mcp/`, `wallet/src/agent.rs`, `pipeline/orchestrator/agent.py`; [AGENT-INBOX.md](AGENT-INBOX.md); pipeline D75, D88, D130, D131; policy engine D180, D201, D221, D222 | The user allows each agent once per session. Each plan is then one question in the wallet showing every value, and the engine's card names the agent. Agents may ask only for payments, requests, recurring payments, mandates and reads, never rule or wallet changes, and at most ten plans in ten minutes |
| Document provenance in meta (405, 601, 604, 605) | Live (stored) / Planned (card) | `pipeline/gate/release.py`; pipeline D40, policy-engine D108 | The pipeline sends them and the engine stores them; showing them on the card is I41 ([handoff](HANDOFF-DOCUMENT-PROVENANCE.md)) |
| Web pages named in a message | Live | `pipeline/readers/web/` (`$webN`, WEB.md); pipeline D47, D48, D106, D107 | HTTPS only; checked like a document (hidden text, injection scan) before any model reads it, with the web model, not the document classifier (clean pages interrupted on medium 1.4%, was 30.4%). Needs Playwright's Chromium and the web model (`uv run python -m pipeline.injection.web_download`, with a Hugging Face token: the repository is private, D108) |
| Pasted text kept apart from typed text | Live | bracketed paste in the wallet → `paste` segment; `pipeline/readers/paste/` (PASTE.md) | Pasted text is data, never the user's instruction, and is checked like a document, with the web model (pipeline D106) |

## Install

| Feature | Status | Where | Notes |
|---|---|---|---|
| Garuda installer (machine detection, installation map, privacy level, install and uninstall) | Branch | `installer/`, `wallet/src/helper.rs` (`Ollama`), `wallet/src/addwallet.rs` (D192 to D211) | Installs for real from an offline bundle (`installer/build-bundle.sh`, D208; Python, its wheels and Foundry's cast bundled, D211), or any manifest whose files are URLs or names beside it: downloads checked against SHA-256, distro packages, Ollama models, the setgid system setup, the policy password, the owner's cast wallet (picked, made or imported, then registered with the engine through `wallet add-wallet`, D202), Tor from the distribution and three privacy levels: Regular, Enhanced (Tor) and Maximum (Tor and zkAPI, D205), zkAPI's setup with Maximum (previewed on the privacy screen; over Tor; network, then `zkapi-clientd` asks the Sepolia password and runs the deposit, or fund later in F7, D203), the first model settings, uninstall. The wallet and the extension start Garuda's Ollama (port 11435) while they run. No PyTorch (D209). Installs `wallet-mcp` (D238) and offers to register it and the `garuda` skill with any selection of Claude Code, Codex, Antigravity and Gemini CLI (D243). The built-in manifest is a demo (`--demo`); hosting the bundle's files is not set up yet |

