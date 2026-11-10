# WinSol: Architecture

WinSol is the Chrome extension users talk to: they type requests, attach files, paste links and answer questions in a side panel, and approve payments in a separate approval window. It holds the keys in an encrypted vault and signs. `winsol-bridge`, a small Rust program, connects it to the pipeline and the policy engine over Unix sockets. Message formats are in [PROTOCOL.md](PROTOCOL.md); threats and controls in [THREAT-MODEL.md](THREAT-MODEL.md).

## Components

```
WinSol extension (Chrome MV3)                         winsol-bridge (Rust)          clients
┌───────────────────────────────────────────┐        ┌──────────────────────┐
│ side panel ─┐                             │        │ stdin/stdout framing │       pipeline.sock ◀─ pipeline (Python)
│ approval  ──┼─ page ports ─▶ service      │ Native │ type allowlist per   │
│ options   ──┘                worker       │◀──────▶│ channel + direction  │◀────▶
│                              └ WinsolCore │ Msging │ token handshake      │       engine.sock   ◀─ policy engine (Rust)
│                                ├ guards   │        │ one client / socket  │
│                                ├ ledgers  │        └──────────────────────┘
│                                ├ vault    │
│                                └ IndexedDB│
└───────────────────────────────────────────┘
```

| Path | What |
|---|---|
| `extension/public/manifest.json` | MV3 manifest: permissions `nativeMessaging`, `storage`, `sidePanel`; strict CSP (`connect-src 'none'`); pinned `key` (ID `lhnbannbljhjgckbfmjdlgjhjdfeghjo`) |
| `extension/src/sw/index.ts` | Service worker: the Native Messaging port, page ports, approval window, badge. Chrome glue only. |
| `extension/src/core/core.ts` | `WinsolCore`: routing, the request state machine, decisions, signing. No `chrome.*` calls, so tests run it in Node. |
| `extension/src/core/guards.ts` | Pure checks on an approval request against the decoded transactions (PROTOCOL.md section 3) |
| `extension/src/core/ledgers.ts` | Spend and nonce ledgers: atomic reservation and nonce uniqueness |
| `extension/src/core/tx.ts` | Decode unsigned EIP-1559 transactions, decode `payChunk`, sign, recover the signer |
| `extension/src/core/vault.ts` | scrypt + AES-GCM vault; binary seed and keys; `withPrivateKey` |
| `extension/src/core/db.ts` | IndexedDB schema |
| `extension/src/core/settings.ts` | WinSol's own limits |
| `extension/src/shared/protocol.ts` | Strict schemas for every incoming message, types for outgoing ones |
| `extension/src/shared/ui.ts` | Page ↔ service worker commands and the snapshot type |
| `extension/src/shared/text.ts` | Text cleaning, exact ETH formatting, address helpers |
| `extension/src/sidepanel/`, `approval/`, `options/` | The three pages (Preact) |
| `extension/src/ui/` | Liquid-glass CSS (midnight, white, lime), components, labels for every code |
| `extension/src/dev/preview.ts`, `src/pages/preview.html` | Development-only preview of the pages with a stubbed `chrome.runtime` and a fixed snapshot (`npm run dev`, then `/pages/preview.html?page=sidepanel\|approval\|options`). Not in the build. |
| `extension/bridge/` | `winsol-bridge` crate and `install.sh` |
| `extension/dev/` | Mock pipeline and mock engine clients |
| `extension/tests/` | Vitest: vault, core, and the end-to-end test through the real bridge |

## Flow of one payment

| Step | Where | What happens |
|---|---|---|
| 1 | Side panel | The user types "pay vinay 0.01 eth" (or attaches a file, or pastes a link). `chat.send` goes to the pipeline. |
| 2 | Pipeline | Asks `chat.question` if a detail is missing; the user answers with a button (`chat.answer`). |
| 3 | Pipeline | Writes the intent to the engine's spool, sends `request.submitted`. |
| 4 | Core | Records the request, sends `review` to the engine. |
| 5 | Engine | Parses, resolves, checks caps. May send `choice.request` (unknown payee) or `password.request` (over a cap); the approval window answers. |
| 6 | Engine | Builds the unsigned transaction(s), sends `approval.request`. |
| 7 | Core | Decodes every transaction and runs the guards and the ledger preview. Any failure: `blocked`, `approval.result` reject, a red card. Otherwise the approval window opens. |
| 8 | Approval window | Shows WinSol's decoded view. Flagged recipients need their last 6 characters typed. The user enters the vault password and presses YES. |
| 9 | Core | Re-runs the guards, takes the account's lock, re-checks the ledgers, decrypts the key, signs every transaction, verifies each signer, records the signatures and spend reservations in one IndexedDB transaction, sends `approval.result`. |
| 10 | Engine | Checks each signed transaction equals the approved one, publishes it, sends `tx.result`. |
| 11 | Core | Settles the ledgers and posts the outcome to the chat from the result code. |

## Request states

`submitted → choice | password → submitted → approval → awaiting_result → done`, with exits to `blocked`, `rejected`, `expired` and `error`. Terminal states never change again; a repeat `approval.request` for a signed request gets the stored signatures back, and a different one under the same id is rejected. Choice and password prompts expire after 10 minutes, approvals at their `expires_at`.

## Concurrency

- One Native Messaging port, messages matched by id.
- Per-request lock (`req:<id>`) around every state change, so a double click or a repeated message can't run twice.
- Per-account lane (`lane:<chainId>:<address>`) around signing, through the Web Locks API (an in-memory lock in tests): one signing at a time per account, in parallel across accounts.
- Spend reservations and nonce records are checked and written in one IndexedDB transaction under the lane.

## Storage (IndexedDB `winsol`)

| Store | Holds |
|---|---|
| `vault` | The encrypted vault record |
| `accounts` | Address, label, derivation index, engine payer name |
| `conversations`, `messages` | Chat history (cleaned text) |
| `requests` | Request records with the approval, WinSol's evaluation, signatures and results |
| `nonces` | Signed nonces per chain and account |
| `spend` | Spend reservations per account |
| `book` | Pinned payee names and any address conflicts |
| `audit` | Decisions and outcomes, no secrets |
| `meta` | Settings, wrong-password counter |

## The bridge

- Started by Chrome through `connectNative("com.winsol.bridge")`; stops when the port closes and removes its sockets.
- Refuses to start if `$WINSOL_HOME` is accessible by other users.
- Creates `pipeline.token` and `engine.token` (`0600`) on first start; clients send them in `hello`.
- Checks the envelope, the type allowlist per channel and direction, ids and sizes. Writes are serialised per destination.
- Logs codes only, to stderr (Chrome's log).

## Build and test

```sh
cd extension && npm ci && npm run build      # → extension/dist (load unpacked in chrome://extensions)
npm test                                     # unit + end-to-end (needs cargo for the bridge)
cd bridge && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
./install.sh                                 # register the bridge with Chrome for WinSol's ID
```

Run the mocks against a running bridge with `npm run mock:pipeline` and `npm run mock:engine` (set `ANVIL_URL` to publish to a local anvil).
