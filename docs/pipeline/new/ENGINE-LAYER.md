# The policy-engine layer (`pipeline/engine/`)

The pipeline does not build or change the engine. It talks to the engine daemon from `policy-engine-daemon-intents` over its Unix socket, as [ENGINE-SOCKET.md](../../ENGINE-SOCKET.md) describes.

## Client (`client.py`)

| Call | Sends | Handles |
|---|---|---|
| `connect()` | `hello` (version 1) | `ready` (network, chain id, payers, reads on/off) |
| `query(what, ...)` | `query` | `done` with `data` |
| `submit(request, attachments)` | `submit` | prompts, then `done` |
| `sequence(steps)` | `sequence` (≤ 8 steps) | prompts, then `done` with `data.steps[]` |

- One JSON object per line, ≤ 1 MiB, ids `c1`, `c2`, …; a `done` for another id is ignored, a prompt for another id is a protocol error.
- Connection or protocol failures are `E_ENGINE_UNREACHABLE` / `E_ENGINE_PROTOCOL`; nothing more is sent.

## Prompts: only the user answers

| Engine prompt | Shown | Answer |
|---|---|---|
| `approve` | the card, drawn by `render_card` from the engine's fields only | keystore password (no echo) → `secret`; empty → `cancel` |
| `password` | reason and details | policy password → `secret`; empty → `cancel` |
| `keystore_password`, `new_password` | wallet name | `secret` / `cancel` |
| `confirm` | the engine's lines, `[needs the policy password]` marks | `yes` / `no` |
| `stuck` | the engine's lines | the user's choice, else `stop` |
| anything else | — | `cancel` |

No model output can answer a prompt: the P-LLM has finished before the engine is contacted, and prompts are read from the user through `UI`. Tag edits on the card (`approve` with `tags[]`) aren't offered by this CLI yet (ISSUES I27).

## Context and delivery (`context.py`)

- `load_context` before each P-LLM call: `ready`, `query context`, `query schema`. If reads are off (`refused`) the P-LLM gets a note and no names; if the engine is unreachable, a note. The engine still checks every name on submit.
- `deliver` sends a `Released`: one `submit`, several `submit`s, or one `sequence`; each `done` is shown to the user (`policy engine [pay] done: sent 1 payment(s)`), `data` as a table for `insight` (`columns`/`rows`) or as JSON otherwise. The memory gets only `intent: code` pairs.

## Codes seen in practice

`ok`, `declined`, `unknown_payer`, `unknown_payee`, `refused` (reads off), `unsupported` (Parsed intents), `stale` (`requested_at` older than 600 s), `bad_request`, `wrong_password`, `policy_denied`. All are shown to the user as the engine wrote them.
