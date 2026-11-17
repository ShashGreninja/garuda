# Features

What the wallet does today, what is a stand-in, and what is only declared. One table per area. Update a row in the same commit as the change (updating-docs skill).

| Status | Meaning |
|---|---|
| **Live** | Built and enforced by the policy engine daemon |
| **Stub** | Works, but stands in for the real component |
| **Declared** | The intent or field is in the contract ([PIPELINE-OUTPUT.md](PIPELINE-OUTPUT.md)); the engine validates it and answers `unsupported` (D91). Building it touches only the engine |
| **Branch** | Built on a branch, not merged yet |
| **Planned** | Agreed, not built |

## Payments

| Feature | Status | Where | Notes |
|---|---|---|---|
| Pay one payee | Live | `pay` intent; `engine/src/daemon/pay.rs` | Card, keystore password, signed in the daemon (D74) |
| Pay several payees in one request | Live | `pay` with lists of up to 100; `daemon/batch.rs` | Batching modes A, B, B.1, B.2 through the payer's BatchPayer (D81), in the saved mode, one chunk per run (no chunk splitting, I38) |
| Per-payee caps, weekly caps, policy-password override | Live | `caps.rs`, `policy.rs`, Cedar | Weekly caps are per chain ID. The password is 4+ characters, hashed with a pepper (D104) |
| Attachments (invoices) | Live | `submit.attachments` | Stored by content after approval (D79) |
| Stuck payment watchdog, speed up, cancel | Live | `daemon/watch.rs`; typed commands | D83 |
| Watchdog on or off | Live | `admin watchdog`; typed `watchdog` | Off needs the policy password (D83, D90) |
| Batching mode | Live | `admin batch_mode`; typed `batch mode` | A, B, B.1, B.2; policy password (D81) |
| Settle pending payments, clear stuck ones | Live | Background pass every 5 min; `admin clear_pending`; typed `clear pending` | Marking one not paid needs the policy password (D77, D82) |
| Speed up or cancel from a prompt | Declared | `tx_control` intent | Handlers exist (`watch::by_hash`) |
| Pay in a token other than ETH | Declared | `pay.assets[]` | Only ETH is paid |
| Ask someone to pay you | Live | `request` intent; `daemon/request.rs` | Confirm card, then a stored request and an EIP-681 link (D102) |
| See transfers on chain, including ones not in history | Live (Ephemery) | `activity` intent; `history` and `insight` include them; `daemon/activity.rs`, `daemon/indexer.rs`, `chain_transfers` (schema v10) | Fetched from the Ephemery chain indexer and stored; history lists them with the wallet's own payments; marks which open request an incoming transfer fits (D112, D114) |
| See, mark paid and cancel payment requests | Live | `status` section `requests`; `request` with `action: "mark_paid"` or `"cancel"` | Paid is the user's word: the chain isn't checked (INADEQUACIES #59) |
| Stale-request refusal | Live | `requested_at`; `daemon/mod.rs` | Over 10 min old or 60 s ahead: `stale` |
| Payment summaries in a sentence | Live | `summary` on `txs[]` and history rows; `log::summary` | Fixed templates, no model (D95); with the weekly cap left after a payment |

## Recurring payments

| Feature | Status | Where | Notes |
|---|---|---|---|
| One or several recurring payments, collected by payees (EIP-7702) | Live | `recurring` intent; `daemon/recurring.rs` | D85 |
| One or several recurring payments, paid from a deposit | Live | `recurring` with `method: "batch_payer"`; `daemon/autopay.rs` | Executor key, D87, D88 |
| Pause, resume, cancel, revoke | Live (typed, extension buttons) / Declared (prompt) | `admin mandate_*` / `mandate` intent | Extension: Recurring page, keystore password on a card |
| Fund or withdraw the deposit | Live (typed, extension buttons) / Declared (prompt) | `admin recurring_fund`, `recurring_withdraw` / `deposit` intent | Extension: Recurring page, keystore password on a card |
| Tags on recurring payments | Declared | `recurring.tags[]` | INADEQUACIES #55 |

## Payees, allow-list and caps

| Feature | Status | Where | Notes |
|---|---|---|---|
| Add or remove a payee | Live | `config` `payee_add`, `payee_remove` | Policy password (D69, D71) |
| Pay or save a payee by ENS name | Live | `payees[]` and `payee_add.ens`; `ens.rs` | ASCII `.eth` only (INADEQUACIES #63); looked up on Sepolia only; a saved one keeps its address (D106) |
| Add a wallet from a prompt | Live | `wallet` intent; `daemon/wallet.rs` | Only the name comes from the prompt; the user picks the keystore file. The engine never creates a wallet (D105) |
| View caps and cap left this week | Live | `status` (`caps.weekly_left_eth`), `query caps` | |
| Change a payee's caps | Live | `config` `payee_set_cap` | Password when loosening |
| Rename a payee | Declared | `config` `payee_rename` | |
| Wallet-wide caps | Declared | `config` `wallet_set_cap` | |

## Tags

| Feature | Status | Where | Notes |
|---|---|---|---|
| Tag suggested per payment, decided on the card | Live | `pay.tags[]`; `daemon/tags.rs` | Linked tag, else suggestion, else `uncategorized`; editable on the card (D91) |
| Link a payee to a tag | Live | On the card, or `config` `tag_link` / `tag_unlink` | |
| Add a tag | Live | `config` `tag_add`, or a new name on the card | |
| Hide a tag | Live (typed) / Declared (prompt) | `admin tag_remove` / `config` `tag_remove` | |
| Rename a tag | Declared | `config` `tag_rename` | |

## Reads and insights

| Feature | Status | Where | Notes |
|---|---|---|---|
| Wallet status (wallets and balances, caps, mandates, deposits, pending, settings, tags, payees, requests) | Live | `status` intent; `query::status` | Sections selectable |
| Payment history with filters | Live | `history` intent, `query log` | The daemon writes a row for every payment, batches and collected cycles included (D81, D86); the CLI's multi-payee `run` and `batch run` still don't (I34) |
| Questions answered with SQL | Live | `insight` intent, `query sql` | Read-only sandbox; rows never go back to the model |
| Grounding for the model | Live | `query context` | Names only |
| Recent prompts and their metadata | Live | `query recent` | `user`-trust meta only |
| Recent results back to the model | Declared | `query recent` with `results: true` | Waits for local inference or zkAPI billing |
| Request log with metadata IDs | Live | `requests`, `request_meta` tables | PIPELINE-OUTPUT section 9 |
| Side panel: the card or the latest payments beside the chat | Live | `wallet/src/panel.rs` | From 100 columns; history only while reads are on (D84) |
| Receipts, node errors and engine answers kept | Live | `receipts`, `node_errors`, `responses` tables; `query tx`, `log --tx`, `query responses`, the wallet's `responses` | Receipts and errors shown as engine-written sentences; raw JSON for `insight` (D103) |

## Rates and swaps

| Feature | Status | Where | Notes |
|---|---|---|---|
| Exchange rate | Declared | `rate` intent | Planned: Uniswap v3 QuoterV2 on Sepolia through `cast call` |
| Exchange rate (pipeline side) | Branch | f04 `offchain/rates.py` | Uniswap Trading API; pipeline-only, may travel as meta 5xx |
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

| Feature | Status | Where | Notes |
|---|---|---|---|
| Daemon under its own user, socket for `pe-clients` | Live | `scripts/setup-engine-user.sh` | D72 |
| Setgid wallet, root-owned pipeline install, dev mode | Live | `scripts/setup-engine-user.sh --mode`, `policy-engine access-mode` (D93) | The wallet drops `pe-clients` right after connecting |
| Pipeline behind the front end, queries relayed | Planned | D94, pipeline I7 | The launcher and the sandbox aren't built (pipeline INADEQUACIES 4) |
| Chrome side panel and approval window | Branch | `extension/`; `policy-engine/bridge/src/bin/wallet-host.rs` | Chat thread from engine fields, a separate approval window with the only password fields, tag edits on the card. The host allow-lists browser messages, binds answers to open prompts, stamps `requested_at` and meta, and runs the pipeline as a child with no socket, network or key. Several saved chats with pinning, rename, search and date groups (D121); a step-by-step working indicator from the real stages of a request; light and dark themes. Attach-a-document button (up to 8 files, 600 KB) sends the files on the `pay` the assistant makes (D120). A stand-in pipeline (`mock_pipeline.py`) until `f01_pipeline` lands |
| Pipeline-reads gate | Live | `admin pipeline_allow` | `dev` mode only; `setgid` mode answers reads and `ready` reports them on (D93) |
| Daemon pentest fixes | Live | D90 | |

## Natural language (the pipeline)

| Feature | Status | Where | Notes |
|---|---|---|---|
| Groq model turning a prompt into intents | Stub | `wallet/src/llm.rs` (D75) | Test-only, sends data to Groq; stands in for the real pipeline |
| Rule-based phrases | Stub | `wallet/src/pipeline.rs` | Used when no Groq key is set |
| Several requests from one prompt | Live (stub side) | `Reply::Plan`, `Reply::Sequence` | Plan items share meta 200 |
| If/else in a prompt | Live (stub side) | `if` plan items; `pipeline::Cond` (pipeline D7) | Reads a balance, cap left or SQL value; the model never sees it. Groq only, not the rule-based mock |
| The real pipeline (CaMeL P-LLM and Q-LLM, OCR) | Planned | `f01_pipeline` | Not merged (I1, I40; pipeline I5, I6) |
