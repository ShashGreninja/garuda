# `engine.sock`: talking to the policy engine daemon

The pipeline (and the `wallet` TUI that hosts it) reaches the policy engine only through this socket (D72). What a request *contains* is [PIPELINE-OUTPUT.md](PIPELINE-OUTPUT.md); this file is how it travels and how the engine asks the user back. The Rust types are `policy-engine/proto/src/lib.rs` (`engine-proto`); that file and this one must agree.

## 1. Connection

| | |
|---|---|
| Path | `/run/policy-engine/engine.sock` (`policy-engine daemon --socket` to change it) |
| Who may connect | Members of the `pe-clients` group (socket mode 0660). The engine records the peer's login name (`SO_PEERCRED`) as the approver; it can't tell which program connected (INADEQUACIES #41) |
| Framing | One JSON object per line, UTF-8, `\n`-terminated, at most 1 MiB. A line that is too long or not a known message gets `done` with code `bad_message` and `re: ""`; the connection stays open |
| Unknown fields | Refused, in every message |
| Version | `hello.version` must be `1` |

Every client message has an `id` (any string, unique per connection). Every engine message about it carries `re: <id>`. A request ends with exactly one `done`.

## 2. Client → engine

```json
{"type":"hello","id":"c1","version":1}
{"type":"submit","id":"c2","request":{"intent":"pay","payer":"savings","payees":["vinay"],"amounts":["0.01"]}}
{"type":"query","id":"c3","query":{"what":"sql","sql":"SELECT ..."}}
{"type":"admin","id":"c4","op":{"op":"pipeline_allow"}}
{"type":"answer","id":"c5","re":"p1","answer":{"kind":"secret","secret":"..."}}
```

| `type` | Fields | Notes |
|---|---|---|
| `hello` | `version` | Answered with `ready`, not `done` |
| `submit` | `request`: a pipeline output | `pay` and `config` run; `recurring` → `unsupported` |
| `query` | `query.what`: `sql` (+ `sql`), `schema`, `caps`, `directory` | PIPELINE-OUTPUT section 8. Refused (`refused`) while pipeline reads are off |
| `admin` | `op.op`: `password_set`, `pipeline_allow`, `pipeline_deny`, `payer_add` (+ `name`, `keystore`: the Foundry keystore file's JSON, still encrypted) | |
| `answer` | `re`: the prompt's `id`; `answer.kind`: `yes`, `no`, `secret` (+ `secret`), `cancel` | The only way past a prompt |

## 3. Engine → client

```json
{"type":"ready","re":"c1","version":1,"network":"sepolia","chain_id":11155111,"payers":["savings"],"password_set":true,"pipeline_reads":false}
{"type":"prompt","id":"p1","re":"c2","prompt":{"kind":"approve","card":{...},"wrong_tries":0}}
{"type":"done","re":"c2","ok":true,"code":"ok","message":"sent 1 payment(s)","data":{"txs":[{"payee_address":"0x...","status":"sent","tx_hash":"0x...","block":12}]}}
```

### Prompts

| `prompt.kind` | Fields | Answer | When |
|---|---|---|---|
| `approve` | `card`, `wrong_tries` | `secret` = the payer's **keystore password** (approves and signs); `cancel` declines | Every payment (D74) |
| `password` | `reason`, `details[]`, `wrong_tries` | `secret` = the **policy password**; `cancel` | Over a cap; a config change that loosens policy; `pipeline_allow`; changing the password |
| `new_password` | | `secret` (8+ characters) | No policy password yet and one is needed |
| `keystore_password` | `wallet`, `wrong_tries` | `secret`; `cancel` | `payer_add`: proves which address the keystore holds |
| `confirm` | `lines[]` (`text`, `needs_password`) | `yes` / `no` | A `config` request |

Three wrong passwords end the request (`wrong_password`). A prompt waits at most 10 minutes (`expired`). While a prompt is open, other requests on the same connection get `busy`.

**The card** (`approve`) is built by the engine from resolved data only: `network`, `chain_id`, `payer_name`, `payer_address`, `balance_eth`, `payments[]` (`payee_name` or null, `payee_address`, `saved`, `amount_eth`, `tx_cap_eth`, `weekly_cap_eth`, `week_total_eth` including this payment, `over_cap`), `total_eth`, `max_fee_eth`. A client must draw it from these fields and nothing the model wrote.

### `done` codes

| Code | Meaning |
|---|---|
| `ok` | Done; `data` holds the answer (`query`), `{"txs": [...]}` (`pay`) or the new wallet (`payer_add`) |
| `declined` | The user said no or cancelled |
| `wrong_password`, `weak_password`, `no_password` | Password problems; nothing changed or was sent |
| `bad_request`, `bad_message`, `bad_version` | The request or line is invalid |
| `unknown_payer`, `unknown_payee`, `duplicate_payee`, `exists` | Name problems. A payee name must be saved first (a `config` request) |
| `policy_denied` | Cedar said no, even with the password |
| `preflight_failed`, `keystore_mismatch`, `signing_failed` | Stopped before anything was sent |
| `not_sent`, `unknown_outcome` | Some or all payments didn't go through, or may have; `data.txs` says which. Unknown ones stay pending |
| `refused` | A `query` the engine won't answer (reads off, or the SQL sandbox refused it) |
| `busy`, `no_prompt`, `disconnected`, `expired`, `unsupported`, `engine_error` | As named |

## 4. Rules for clients

- Show the card and every prompt exactly from the engine's fields. Never let model output answer a prompt; only the user's keystrokes do.
- Read passwords without echo, send them once, wipe the buffer. Never log them or put them in a model's context.
- Show query rows and the SQL to the user; never send rows back to the model.
- Warn the user before sending a prompt to a non-local model (I36).
- Exception: the test wallet with a Groq key (D75) sends rows to the model and does not warn, for dummy data only.
