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
| Limits | At most 32 connections at once; more are closed at accept. A write to a client that stops reading times out after 10 s and ends that connection, its request and its hold on the lock (D90) |

Every client message has an `id`: 1 to 64 of `A-Z a-z 0-9 _ . : -`, unique per connection (anything else is `bad_message`, since the id is echoed and logged; D90). Every engine message about it carries `re: <id>`. A request ends with exactly one `done`.

## 2. Client → engine

```json
{"type":"hello","id":"c1","version":1}
{"type":"submit","id":"c2","request":{"intent":"pay","payer":"savings","payees":["vinay"],"amounts":["0.01"]},"tags":["rent"]}
{"type":"sequence","id":"c6","steps":[{"request":{"intent":"config","changes":[...]}},{"request":{"intent":"pay",...},"tags":["rent"]}]}
{"type":"query","id":"c3","query":{"what":"sql","sql":"SELECT ..."}}
{"type":"admin","id":"c4","op":{"op":"pipeline_allow"}}
{"type":"answer","id":"c5","re":"p1","answer":{"kind":"secret","secret":"..."}}
```

| `type` | Fields | Notes |
|---|---|---|
| `hello` | `version` | Answered with `ready`, not `done` |
| `submit` | `request`: a pipeline output; `tags[]` and `attachments[]` (optional, `pay` only; an attachment is `{filename, content}` with the bytes base64) | `pay`, `config` and `recurring` run (`recurring`: one card for every mandate, D85; `data`: `{tx_hash, mandates: [<mandate row>]}`, plus `contract` and `executor` with `method: "batch_payer"`, D87). No tags: `uncategorized`. A tag that doesn't exist is refused with `unknown_tag` before anything is asked; tags are created only by a `config` `tag_add` (D80) |
| `sequence` | `steps[]`: 1 to 8 of `{request, tags[], attachments[]}`, each what a `submit` carries | Several pipeline outputs from one prompt (add a payee, then pay them), run in order under one lock so nothing lands between them. Each step asks exactly as its own `submit` would. The first step that doesn't succeed ends the request with its code; later steps don't run. `data.steps[]`: `{ok, code, message, data}` per step that ran (D78) |
| `query` | `query.what`: `sql` (+ `sql`), `schema`, `caps`, `directory`, `log`, `tx` (+ `hash`), `tags`, `pending`, `mandates` | PIPELINE-OUTPUT section 8, and below. Refused (`refused`) while pipeline reads are off |
| `admin` | `op.op`: `password_set` (changes it: the old one first; the first one is never set over the socket, D90), `pipeline_allow`, `pipeline_deny`, `payer_add` (+ `name`, `keystore`: the Foundry keystore file's JSON, still encrypted, at most 8 KiB; policy password; at most 32 wallets; D90), `tag_remove` (+ `name`), `clear_pending`, `batch_mode` (+ `mode`: `A`, `B`, `B.1` or `B.2`; policy password, D81), `speed_up` / `cancel` (+ `hash`: any hash the payment went out under; an `approve` card, no policy password; `data`: `{tx_hash, first_hash}`), `watchdog` (+ `on`: bool; off needs the policy password, on doesn't) (D83, D90), `mandate_pause` / `mandate_cancel` (+ `payer`, `id`), `mandate_resume` (+ `payer`, `id`, `pay_missed`: bool, default false), `mandate_revoke` (+ `payer`) (each an `approve` card, no policy password; D90; for a deposit-paid mandate, id 1 000 001 and up, the call goes to its RecurringPayer, D87), `recurring_fund` (+ `payer`, `deposit`, `gas`: ETH strings, empty for none), `recurring_withdraw` (+ `payer`, `amount`: ETH string, absent = the whole deposit, `sweep_gas`: bool), `recurring_rotate` (+ `payer`) (each an `approve` card; `data`: `{contract, executor}`; D87, D88), `calibrate` (no password; measures gas on an anvil fork, minutes), `network_use` (+ `network`: `sepolia`, `ephemery`, `hoodi` or `anvil`; no password), `rpc_add` (+ `network`, `name`, `url`: http(s), at most 512 bytes, may hold an API key; policy password), `rpc_use` (+ `network`: absent = the active one, `name`; no password), `rpc_remove` (+ `network`: absent = the active one, `name`; presets can't be removed) (D92) | `clear_pending`: below. Networks and providers: below. Everything that needs the policy password answers `no_password` while none is set |
| `answer` | `re`: the prompt's `id`; `answer.kind`: `yes`, `no`, `secret` (+ `secret`), `cancel`, `choice` (+ `choice`, for `stuck`) | The only way past a prompt |

History queries (`policy-engine log`'s filters, D76):

| `what` | Fields (all optional except `hash`) | `data` |
|---|---|---|
| `log` | `since` (`7d`, `24h`, `2026-06-01`, `2026-06`), `until` (a date), `month` (`2026-06`), `tags[]` (all of them), `payee` (name or address), `status`, `limit` (0 = 20) | History rows, newest first (camelCase: `occurredUtc`, `status`, `payeeName`, `payeeAddress`, `amountDisplay`, `tags`, `txHash`, ...) |
| `tx` | `hash` | `{"transaction": <row>, "attachments": [{filename, filetype, sha256, size}], "same_transaction": [<row>...]}`: the other payments of a batch share the hash (D81). Never the engine's file path |
| `tags` | | `[{tagId, displayName, isActive, txCount}]` |
| `pending` | | Rows still `pending` (outcome unknown). A collected recurring cycle is never pending |
| `mandates` | | `{"chain_id", "mandates": [{payer, payer_address, id, method, contract, payee, payee_address, amount_eth, every, start, count, status, paid, collectable_now, collectable_eth, next_due}], "deposits": [{payer_address, contract, deposit_eth, owed_eth, executor, executor_gas_eth, warnings[]}]}`: `paid`, `collectable_*` and `next_due` are read from the chain (`null` if the call fails, as after a revoke) (D85). For `method: "batch_payer"`, `collectable_*` is what the next run pays; `deposits` warns when the deposit or the executor's gas won't cover what is left (D87, D88) |

A history row for a collected recurring cycle also has `mandate` (`<payee name or address> #<id>`) and `cycle` (`3/12`, 1-based); other rows leave both out (D86).

`clear_pending` (D77) first settles every pending payment whose transaction has a receipt, then sends one `confirm` per payment still pending on this chain whose nonce another transaction has already used: `yes` marks it not paid (the policy password is asked once, or chosen if none is set), `no` leaves it, `cancel` stops. A payment whose nonce is not used yet can still be mined, so it isn't offered (D82). `data`: `{settled, cleared, left, waiting}`, `waiting` being those.

The daemon also runs that settling pass by itself at start and every 5 minutes, skipped while a request is open, on the active network and on every other network with a pending payment or a recurring contract, each through its own provider (D92).

**Networks and providers (D92).** The networks are pinned in the engine; a provider is a named RPC URL on one of them. `ready.networks` lists each network's providers: `startup` (the URL the daemon started with, when it isn't a preset), the built-in presets, then the user's. Every request runs on the active network as it was when the request started, through that network's provider. `network_use` and `rpc_use` check the provider's `eth_chainId` against the network's pin before saving the switch; `rpc_add` asks for the policy password first, then checks it. A provider on the wrong chain or out of reach is refused with `bad_rpc`, and nothing changes. `rpc_use` doesn't change the active network. `rpc_remove` of the provider a network was using puts that network back on its first provider. `data` for `network_use`, `rpc_use` and `rpc_add`: `{network, chain_id, rpc}`. The engine never sends a provider's URL back: messages show only `scheme://host[:port]`. `speed_up` and `cancel` work on the payment's own network, active or not.

## 3. Engine → client

```json
{"type":"ready","re":"c1","version":1,"network":"sepolia","chain_id":11155111,"rpc":"publicnode","networks":[{"name":"sepolia","rpc":"publicnode","rpcs":["publicnode"]},{"name":"ephemery","rpc":"ephemery-dev","rpcs":["ephemery-dev","bordel","ours"]},...],"payers":["savings"],"password_set":true,"pipeline_reads":false,"watchdog":true}
{"type":"prompt","id":"p1","re":"c2","prompt":{"kind":"approve","card":{...},"wrong_tries":0}}
{"type":"done","re":"c2","ok":true,"code":"ok","message":"sent 1 payment(s)","data":{"txs":[{"payee_address":"0x...","status":"sent","tx_hash":"0x...","block":12}]}}
```

`ready`: `network` and `chain_id` are the active network's (`chain_id` 0 when Ephemery's provider can't be reached: its ID is read from the provider), `rpc` its provider, `networks[]` every pinned network as `{name, rpc, rpcs[]}` (D92).

### Prompts

| `prompt.kind` | Fields | Answer | When |
|---|---|---|---|
| `approve` | `card`, `wrong_tries` | `secret` = the payer's **keystore password** (approves and signs); `cancel` declines | Every payment (D74) |
| `password` | `reason`, `details[]`, `wrong_tries` | `secret` = the **policy password**; `cancel` | Over a cap; a config change that loosens policy; `pipeline_allow`; changing the password |
| `new_password` | | `secret` (8+ characters) | `password_set`, after the old password |
| `keystore_password` | `wallet`, `wrong_tries` | `secret`; `cancel` | `payer_add`: proves which address the keystore holds |
| `confirm` | `lines[]` (`text`, `needs_password`) | `yes` / `no` (`cancel` stops a `clear_pending`) | A `config` request; each stuck payment in `clear_pending` |
| `stuck` | `lines[]` (engine-written: the payments, why it is stuck, what waits behind it, a failed last try), `choices[]` | `choice` with `choice`: `wait`, `speed_up`, `cancel` or `stop`; anything else stops watching | A payment not mined after 3 blocks, under the base fee, or 60 s without a block, while the watchdog is on (D83). `speed_up` and `cancel` are followed by an `approve` card |

Three wrong passwords end the request (`wrong_password`). Wrong guesses also count across requests and restarts, per kind (policy, keystore): after three in a row the engine refuses that password's requests with `locked` for 30 s, doubling per further wrong guess up to 15 minutes; a right one resets it (D90). A prompt waits at most 10 minutes (`expired`). While a prompt is open, other requests on the same connection get `busy`.

**The card** (`approve`) is built by the engine from resolved data only: `network`, `chain_id`, `payer_name`, `payer_address`, `balance_eth`, `payments[]` (`payee_name` or null, `payee_address`, `saved`, `amount_eth`, `tx_cap_eth`, `weekly_cap_eth`, `week_total_eth` including this payment, `over_cap`), `total_eth`, `max_fee_eth`, `tags[]` (all existing), `notes[]` (engine-written lines on how it is sent: the batching mode and its example, which payments share a transaction, a one-time BatchPayer deploy; D81), `files[]` (`name, size bytes, sha256 <12 hex>` per attachment, stored if approved).

**Several payees (D81):** a `pay` with more than one payee runs in the saved batching mode. In B, B.1 and B.2 the payments to accounts without code go in one `payChunk` call to the payer's BatchPayer; the rest are plain transfers. The first batch from a wallet sends an `approve` card with no payments and a deploy note first; approving it deploys the BatchPayer, then the payments' card follows. `data.txs[]` per payment: `status` `sent`, `failed` (skipped in B.2, or refused by the node), `reverted`, `not_sent` (after a transaction that failed to publish, D82) or `unknown`, with `tx_hash`.

**Attachments (D79):** at most 8 per payment, all of them inside the 1 MiB line. A name is 1-64 of `a-z A-Z 0-9 space . _ -` and can't start with `.`; the type is the extension. An attachment on a `config` request, a bad name or an empty file is `bad_request`. Approved files are stored once by content and linked to every history row of the payment; `tx` lists them without the path. A client must draw it from these fields and nothing the model wrote.

### `done` codes

| Code | Meaning |
|---|---|
| `ok` | Done; `data` holds the answer (`query`), `{"txs": [...]}` (`pay`), the new wallet (`payer_add`) or `{settled, cleared, left, waiting}` (`clear_pending`) |
| `declined` | The user said no or cancelled |
| `wrong_password`, `weak_password`, `no_password`, `locked` | Password problems; nothing changed or was sent. `no_password`: none is set, and it is set only outside the socket (`policy-engine password set` as the engine user). `locked`: too many wrong guesses; the message says how long to wait |
| `bad_request`, `bad_message`, `bad_version` | The request or line is invalid |
| `unknown_payer`, `unknown_payee`, `unknown_tag`, `duplicate_payee`, `exists` | Name problems. A payee name or tag must be saved first (a `config` request) |
| `policy_denied` | Cedar said no, even with the password |
| `preflight_failed`, `keystore_mismatch`, `signing_failed` | Stopped before anything was sent |
| `not_sent`, `unknown_outcome` | Some or all payments didn't go through, or may have; `data.txs` says which (`status` `cancelled`: a cancel was mined at its nonce, D83). Unknown ones stay pending, with their hash recorded, until reconciled; `speed_up` / `cancel` take that hash |
| `not_found`, `not_pending`, `already_mined`, `cancelled` | `speed_up` / `cancel`: no such transaction from the daemon, the payment is settled, its nonce is used, or a speed-up after a cancel. `mandate_*`: no such mandate or no mandates on that wallet (`not_found`), or a mandate transaction cancelled at its nonce (`cancelled`). `rpc_use` / `rpc_remove`: no such provider on that network (`not_found`). `rpc_add`: the name is taken (`exists`) |
| `refused` | A `query` the engine won't answer (reads off, or the SQL sandbox refused it) |
| `bad_rpc` | The provider reports a chain ID that isn't its network's, or can't be reached; nothing changed (D92). A request on Ephemery gets it when the active provider is down |
| `busy`, `no_prompt`, `disconnected`, `expired`, `unsupported`, `engine_error` | As named |

## 4. Rules for clients

- Show the card and every prompt exactly from the engine's fields. Never let model output answer a prompt; only the user's keystrokes do.
- Read passwords without echo, send them once, wipe the buffer. Never log them or put them in a model's context.
- Show query rows and the SQL to the user; never send rows back to the model.
- Warn the user before sending a prompt to a non-local model (I36).
- Exception: the test wallet with a Groq key (D75) sends rows to the model and does not warn, for dummy data only.
