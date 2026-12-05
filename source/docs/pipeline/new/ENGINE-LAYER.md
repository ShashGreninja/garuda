# The policy-engine layer (`pipeline/engine/`)

The pipeline does not connect to the engine. The `wallet` front end is the only `engine.sock` client (pipeline D49 and D55, policy engine D94): it starts the pipeline as its child (`python -I -m pipeline.serve`, [PIPELINE-STDIO.md](../../PIPELINE-STDIO.md)), relays the pipeline's engine reads, and runs the requests the pipeline hands back. Engine prompts, the approval card and every password stay in the wallet.

## Reads (`client.py`)

| Call | Sends to the wallet | Gets back |
|---|---|---|
| `RelayEngine.connect()` | nothing | the engine's `ready` the wallet passed in `hello` (or a later `ready` line); `E_ENGINE_UNREACHABLE` when it passed none |
| `RelayEngine.query(what, ...)` | `{"type": "query", "id": "pN", "query": {"what": ...}}` | the engine's `done`, relayed as `done{re}`, as a `Done(ok, code, message, data)` |

- The wallet forwards only `context`, `schema` and `recent` (with `results: false`); anything else it answers `refused` without reaching the engine.
- `EngineClient` is the interface `context.py` uses (`connect`, `query`); tests use `tests/fixtures/fake_wallet.py` `FakeEngine`.
- Query rows and read results go to the user only, never back to a model.

## Context (`context.py`)

`load_context` before each P-LLM call: `ready`, `query context`, `query schema`. If reads are off (`refused`) the P-LLM gets a note and no names; if the wallet has no engine, a note. The engine still checks every name when the wallet submits the request.

## Delivery: the wallet's job

The graph ends at the release gate. `run_turn` returns the gate's `Released`, and `serve.py` sends it as one `reply` (`reply_of`):

| `Released.mode` | `reply` |
|---|---|
| `single` | the request object |
| `parts` | `{"plan": [requests]}` (independent requests) |
| `sequence` | `{"steps": [requests]}` (dependent requests, one engine lock) |
| `plan` | `{"plan": [items]}`, items being requests or `if` items (D50) |

`attach` maps a top-level request index to the `$docN` handles whose files the wallet adds to that `submit` (or `sequence` step); the pipeline never sends file contents. The wallet runs the reply through the same `act()` as its mock, shows the card, asks for passwords and shows each `done`. Afterwards it sends `note{results: [{intent, code}]}`, and the next turn's conversation memory gets `[engine answered: pay: ok]`, never data, hashes or rows.

## Codes seen in practice

`ok`, `declined`, `unknown_payer`, `unknown_payee`, `refused` (reads off), `unsupported` (Parsed intents), `stale` (`requested_at` older than 600 s), `bad_request`, `wrong_password`, `policy_denied`. The wallet shows them as the engine wrote them; the pipeline sees only the codes (`note`).
