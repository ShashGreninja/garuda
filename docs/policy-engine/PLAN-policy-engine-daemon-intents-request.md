# Plan policy-engine-daemon-intents-request: payment requests

**Branch:** `policy-engine-daemon-intents-request` (from `policy-engine-daemon-intents`; first pushed as `request-feature`)
**Parent doc set:** `docs/policy-engine/`

Background: [DECISIONS.md](DECISIONS.md) (D102) · [ISSUES.md](ISSUES.md) (I43) · [INADEQUACIES.md](INADEQUACIES.md) (#59) · [../PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) (3.5, 3.6) · [../pipeline/DECISIONS.md](../pipeline/DECISIONS.md) (D8)

## What this branch builds

The user asks someone to pay them, gets a link to send, and closes the request when it's paid or no longer wanted. Nothing is signed or sent by the engine, and it doesn't watch the chain.

| Step | Where | What |
|---|---|---|
| Create | `input/request.rs`, `daemon/request.rs::create` | Resolve the wallet (payer list) and counterparty (saved name or address), refuse the wallet itself, confirm from resolved data, store a `payment_requests` row, answer the EIP-681 link |
| Mark paid, cancel | `daemon/request.rs::settle` | `action: "mark_paid"` or `"cancel"`, `id`: a confirm naming the request, then `paid` or `cancelled` |
| Read | `query.rs` | `status` section `requests`; `payment_requests` readable by `insight`; open requests as labels in `query context` |
| Wallet | `wallet/src/{pipeline,llm,main}.rs` | `request 0.5 eth from alice [into savings]`, `ask alice for 0.5`, `requests`, `mark request 3 paid`, `cancel request 3`; the model's prompt; the `requests` section's layout |

## Storage

History schema v7: `payment_requests` (`storage.rs`), with `Writer::add_payment_request`, `payment_requests`, `settle_payment_request` and `Reader::payment_requests`.

## Shared files

`types.rs` (`Request::PaymentRequest`, `PaymentRequest::{Create, MarkPaid, Cancel}`, `Declared::RequestAsset`) and `main.rs` (the CLI refuses `request`) change. Said in the PR.

## Tests

- Unit: `input/request.rs` (create, mark paid, cancel, refusals), `storage.rs` (`a_v6_history_migrates_to_v7_and_settles_a_request_once`), the example files in `pipeline-outputs/` (`request.json`, `request-address.json` valid; three invalid), `wallet` (`pipeline.rs` commands, `llm.rs` replies accepted by the engine).
- `tests/daemon.rs` `payment_requests` on anvil: unknown wallet and payee, the wallet itself, a decline, two requests, mark paid (not found, declined, done; reconcile leaves it), the `status` section and an `insight` sum, cancel, and neither action on a closed request (`not_pending`).

## Not in this branch

Tokens (needs the token code of PR #36), checking the chain for the payment (INADEQUACIES #59), notifying the user when money arrives.
