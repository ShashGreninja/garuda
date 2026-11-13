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
| Pay several payees in one request | Live | `pay` with lists of up to 100; `daemon/batch.rs` | Batching modes A, B, B.1, B.2 through the payer's BatchPayer, or the wallet itself under EIP-7702 (D81, D100) |
| One transaction per payment, chosen on the card | Live | `Card.separate_note`, `Answer::Approve.separate` | Also skips a first batch's setup (D96, D100) |
| EIP-7702 opt-in per wallet | Live | `daemon/eip7702.rs`; `admin eip7702`, `admin batch_method` | Risks shown, asked twice, password to change; one delegate per wallet (D94, D95) |
| Batch ERC-20 payments | Live (Sepolia) | `BatchPayer.payTokenChunk`, `BatchExecutor.payTokenChunk` | One transaction per asset; exact approve through the BatchPayer (D100, D101) |
| Per-payee caps, weekly caps, policy-password override | Live | `caps.rs`, `policy.rs`, Cedar | Weekly caps are per chain ID |
| Attachments (invoices) | Live | `submit.attachments` | Stored by content after approval (D79) |
| Stuck payment watchdog, speed up, cancel | Live | `daemon/watch.rs`; typed commands | D83 |
| Speed up or cancel from a prompt | Live | `tx_control` intent; `watch::walk_stuck`, `watch::by_hash` | `"stuck"` walks pending payments in nonce order on the watchdog prompt (D97) |
| Pay in a token other than ETH | Live (Sepolia) | `pay.assets[]`; `tokens.rs` | WETH, USDC, DAI, LINK pinned; `token add`; caps count the Uniswap ETH value (D101) |
| Stale-request refusal | Live | `requested_at`; `daemon/mod.rs` | Over 10 min old or 60 s ahead: `stale` |

## Recurring payments

| Feature | Status | Where | Notes |
|---|---|---|---|
| One or several recurring payments, collected by payees (EIP-7702) | Live | `recurring` intent; `daemon/recurring.rs` | D85 |
| One or several recurring payments, paid from a deposit | Live | `recurring` with `method: "batch_payer"`; `daemon/autopay.rs` | Executor key, D87, D88 |
| Pause, resume, cancel, revoke | Live | `admin mandate_*`, `mandate` intent | Several mandates on one card; a payee with several is ticked by the user (D97) |
| Fund or withdraw the deposit | Live | `admin recurring_fund`, `recurring_withdraw`, `deposit` intent | D97 |
| Tags on recurring payments | Live | `recurring.tags[]`; `mandate_tags` | Decided on the card, every cycle carries it (D99) |
| Recurring payments in tokens | Planned | `recurring.assets[]` | Answered `unsupported`; needs ERC-20 in MandateExecutor and RecurringPayer (INADEQUACIES #57) |

## Payees, allow-list and caps

| Feature | Status | Where | Notes |
|---|---|---|---|
| Add or remove a payee | Live | `config` `payee_add`, `payee_remove` | Policy password (D69, D71) |
| View caps and cap left this week | Live | `status` (`caps.weekly_left_eth`), `query caps` | |
| Change a payee's caps | Live | `config` `payee_set_cap` | Password when loosening |
| Rename a payee | Live | `config` `payee_rename` | Always the password (D98) |
| Wallet-wide caps | Live | `config` `wallet_set_cap`; Cedar `Wallet` attributes | Every payee together, per chain; password when loosening or going over (D98) |

## Tags

| Feature | Status | Where | Notes |
|---|---|---|---|
| Tag suggested per payment, decided on the card | Live | `pay.tags[]`; `daemon/tags.rs` | Linked tag, else suggestion, else `uncategorized`; editable on the card (D91) |
| Link a payee to a tag | Live | On the card, or `config` `tag_link` / `tag_unlink` | |
| Add a tag | Live | `config` `tag_add`, or a new name on the card | |
| Hide a tag | Live | `admin tag_remove`, `config` `tag_remove` | D98 |
| Rename a tag | Live | `config` `tag_rename` | Past payments, links and recurring payments follow (D98) |

## Reads and insights

| Feature | Status | Where | Notes |
|---|---|---|---|
| Wallet status (wallets and balances, caps, mandates, deposits, pending, settings, tags, payees) | Live | `status` intent; `query::status` | Sections selectable |
| Payment history with filters | Live | `history` intent, `query log` | |
| Questions answered with SQL | Live | `insight` intent, `query sql` | Read-only sandbox; rows never go back to the model |
| Grounding for the model | Live | `query context` | Names only |
| Recent prompts and their metadata | Live | `query recent` | `user`-trust meta only |
| Recent results back to the model | Declared | `query recent` with `results: true` | Waits for local inference or zkAPI billing |
| Request log with metadata IDs | Live | `requests`, `request_meta` tables | PIPELINE-OUTPUT section 9 |

## Rates and swaps

| Feature | Status | Where | Notes |
|---|---|---|---|
| Exchange rate | Live (Sepolia) | `rate` intent | Uniswap v3 QuoterV2 through `cast call`, best fee tier (D101) |
| Exchange rate (pipeline side) | Branch | f04 `offchain/rates.py` | Uniswap Trading API; pipeline-only, may travel as meta 5xx |
| Swap | Live (Sepolia) | `swap` intent; `daemon/swap.rs`; `admin slippage` | SwapRouter02 multicall with deadline; wallet caps; slippage 50 bps by default (D101) |

## Networks and RPC

| Feature | Status | Where | Notes |
|---|---|---|---|
| Sepolia and anvil | Live | `cast.rs` | Pinned |
| Ephemery and Hoodi, user-chosen RPC providers, switching | Branch | `policy-engine-daemon-networks` (D92) | Chain ID checked against the pin |
| Switching network from a prompt | Declared | `network` intent | Live once D92 merges |

## Access and safety

| Feature | Status | Where | Notes |
|---|---|---|---|
| Daemon under its own user, socket for `pe-clients` | Live | `scripts/setup-engine-user.sh` | D72 |
| Setgid wallet, root-owned pipeline install, dev mode | Branch | `policy-engine-daemon-access` (D93) | |
| Pipeline-reads gate | Live | `admin pipeline_allow` | Dropped in setgid mode (D93) |
| Daemon pentest fixes | Live | D90 | |

## Natural language (the pipeline)

| Feature | Status | Where | Notes |
|---|---|---|---|
| Groq model turning a prompt into intents | Stub | `wallet/src/llm.rs` (D75) | Test-only, sends data to Groq; stands in for the real pipeline |
| Rule-based phrases | Stub | `wallet/src/pipeline.rs` | Used when no Groq key is set |
| Several requests from one prompt | Live (stub side) | `Reply::Parts`, `Reply::Sequence` | Parts share meta 200 |
| The real pipeline (CaMeL P-LLM and Q-LLM, OCR) | Planned | `f01_pipeline` | Not merged (I1, I40; pipeline I5, I6) |
