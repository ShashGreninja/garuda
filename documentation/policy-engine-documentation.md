# Policy Engine Architecture & System Integration

## Overview
The **Policy Engine** (`policy-engine/`) is the trusted execution and security boundary of our AI-assisted Ethereum wallet. Because natural-language requests are planned by LLMs in the **CaMeL pipeline** (`pipeline/`) or submitted by external agents, the engine treats every incoming request as **untrusted**. It isolates private keys, enforces spending caps and **Cedar** authorization policies (`policy-engine/policy/policy.cedar`), renders deterministic approval cards from resolved on-chain/local state, and signs transactions in-process before broadcasting via Foundry's `cast` on pinned testnets (**Sepolia, Ephemery, Hoodi, and local Anvil**).

---

## Trust Boundary & OS-Level Isolation
The engine runs as a hardened daemon (`policy-engine daemon`) under a dedicated OS user (`policy-engine`) and exposes a single Unix domain socket (`/run/policy-engine/engine.sock`, mode `0660`, group `pe-clients`).

- **Process & Key Isolation:** Private keys live exclusively in encrypted Foundry keystores owned by the `policy-engine` user. The daemon sets `PR_SET_DUMPABLE=0` and `RLIMIT_CORE=0`, runs under a restricted `systemd` unit (`NoNewPrivileges`, `ProtectSystem=strict`, `MemoryDenyWriteExecute`), and zeroizes socket input buffers immediately after parsing.
- **Access Modes:** In `setgid` mode, only the setgid-wrapped `wallet` binary can connect to `engine.sock` (dropping `pe-clients` immediately after connecting), while the Python CaMeL pipeline runs as a sandboxed child (`python -I -m pipeline.serve`) under Landlock with no socket, network-key, or keystore access.
- **Approver Attribution:** The daemon identifies the connecting user via `SO_PEERCRED` and records that login as the `approver` in SQLite history.

---

## Request Lifecycle (End-to-End Flow)

1. **Untrusted Intake (`engine-proto`):** Clients send one-line JSON messages (`submit`, `sequence`, `query`, `answer`, `strike`, `authorize`) over `engine.sock`. Requests older than 600s or more than 60s ahead (`requested_at`) are rejected as `stale`, and unknown fields are refused.
2. **Strict Parsing & Resolution (`input/`, `resolve.rs`, `ens.rs`):** `input::parse_full` deserializes the payload into strongly typed `Request` variants (`Pay`, `Recurring`, `Directory`, `PaymentRequest`, `Declared`, `Read`). Saved payer/payee names are resolved against `store.json` (and `.eth` names via Sepolia-only forward/reverse ENS checks) into a `ResolvedTx`.
3. **Caps & Cedar Policy Evaluation (`caps.rs`, `policy.rs`):** Per-transaction and rolling 7-day weekly caps (including reserved recurring mandate obligations) are checked across all user wallets. Cedar evaluates a conditional `permit` rule (`send-within-caps-or-overridden`) with **default-deny semantics**—any evaluation error fails closed. Over-cap payments or policy-loosening changes (adding payees, raising/removing caps, allowing pipeline reads, lowering safety guards) require the **policy password** (peppered Argon2id hash, backed by exponential lockout in `tries.json`).
4. **Preflight & Unsigned Construction (`cast.rs`, `batch/`, `multi/`):** The engine runs `cast` preflight checks and constructs unsigned EIP-1559 transactions (`cast mktx --raw-unsigned`) for single transfers, `BatchPayer.payChunk` multi-payee batches, EIP-7702 recurring delegations, or `RecurringPayer` deposits.
5. **Deterministic Human Approval (`daemon/pay.rs`):** The daemon sends an `approve` card built **strictly from resolved data** (addresses, amounts, caps, fees, tags, and attachment hashes—never LLM text). The user unlocks signing by entering the payer's **keystore password**.
6. **In-Process Signing, Broadcast & Watchdog (`daemon/sign.rs`, `daemon/watch.rs`, `storage.rs`):** `unlock_file` decrypts the keystore into an in-memory `k256::SigningKey` (zeroized on drop), signs the transaction, verifies the signed bytes match the approved fields, records the nonce and hash write-ahead in `store.json` and SQLite (`policy-engine.db`), and broadcasts via `cast publish`. A background watchdog and 5-minute reconciler track receipts, surface `stuck` prompts (`speed_up` / `cancel`), and settle final outcomes.

---

## Interaction with the Rest of the Codebase

| Component | Role & Interface with Policy Engine |
|---|---|
| **CaMeL Pipeline (`pipeline/`)** | Plans natural-language prompts (`P-LLM`), extracts untrusted documents/web pages (`Q-LLM`), and passes a release gate before emitting `output.json` intents. Never touches `engine.sock` or keys directly. |
| **Terminal Wallet (`policy-engine/wallet/`)** | Primary front end (`wallet`). Parses `/` commands, launches the sandboxed pipeline child (`helper.rs`), relays allowed read `query` calls (`context`, `schema`, `recent`), renders approval cards/popups, and manages `zkAPI` UDS inference (`authorize` prompt). |
| **Chrome Extension & Bridge (`extension/`, `policy-engine/bridge/`)** | Second front end. `wallet-host` runs the same sandboxed CaMeL child and connects Chrome's side panel and isolated approval window to `engine.sock`. |
| **External agents (`wallet submit`)** | A coding agent writes a plan file and runs `wallet submit`, which opens a wallet window that asks the user. Plans are still validated by the CaMeL gate, capped, checked by Cedar, and confirmed by the user on the engine's approval card. |
| **On-Chain & Indexer Integrations** | `rates.rs` queries Uniswap V3 `QuoterV2` on Sepolia via `cast call`; `daemon/activity.rs` syncs Ephemery chain history via JSON-RPC/GraphQL indexers. |

