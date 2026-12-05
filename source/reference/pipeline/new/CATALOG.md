# The catalog (`pipeline/catalog/`)

One place lists everything the P-LLM may use. `spec.py` feeds the P-LLM prompt (`render()`; `render(compact=True)`, without the per-intent `e.g.` lines, for the planner's one retry after an HTTP 413, D74) and the gate (field kinds and untrusted policy). `intents.py` holds the pydantic models that *are* the engine contract on the pipeline side.

## Intents (source: `policy-engine-daemon-intents`, reference/PIPELINE-OUTPUT.md section 3)

| Intent | Kind | Engine status | Fields (pipeline call) |
|---|---|---|---|
| `pay` | action | Live | `payer?`, `payees[]`, `amounts[]`, `tags[]?`, `assets[]?` (ETH, USDC or USDT per payment; each amount in its own asset, D110, D111, D112) |
| `recurring` | action | Live | `payer?`, `payees[]`, `amounts[]`, `starts[]`, `every[]`, `counts[]`, `caps[]`, `method?`, `deposit_cycles?`, `align_days?`, `skip_missed?` |
| `directory` | action | Live | `changes[]`: `payee_add` (`address` or `ens`), `payee_set_cap`, `payee_remove`, `tag_add`, `tag_link`, `tag_unlink`, `tag_remove`, `payee_rename`, `tag_rename`, `wallet_set_cap` (the last three Parsed). Was `config` (D65) |
| `swap` | action | Parsed | `payer?`, `sell`, `buy`, `exact`, `amount` |
| `mandate` | action | Live | `payer?`, `action`, `mandates[]?`, `pay_missed?` |
| `deposit` | action | Live | `payer?`, `action` (`fund`, `withdraw`, `rotate`), `deposit?`, `gas?`, `amount?`, `sweep_gas?` |
| `tx_control` | action | Live | `action` (`speed_up`, `cancel`, `clear_pending`), `target?` (required for speed_up / cancel, refused with clear_pending) |
| `network` | action | Live | `action` (`use`, `add_rpc`, `remove_rpc`, `calibrate`), `network` (sepolia, anvil, ephemery, hoodi), `rpc?`, `url?` (`add_rpc`: `$webN`, the gate puts the typed URL back); never a `sequence` step |
| `settings` | action | Live | `action` (`change_password`, `allow_reads`, `deny_reads`); must be the prompt's only request |
| `preferences` | action | Live | `batch_mode?`, `recurring_method?`, `watchdog?`; at least one |
| `request` | action | Live | `action?` (`create`, `mark_paid`, `cancel`); create: `wallet?` (default wallet), `counterparty`, `amount`, `asset?`; mark_paid / cancel: `id` only |
| `wallet` | action | Live | `action` (`add`), `name` |
| `status` | read | Live | `sections[]?`, `payees[]?` |
| `history` | read | Live | `since?`, `until?`, `month?`, `tags[]?`, `payee?`, `status?`, `limit?`, `direction?` (`in`/`out`/`all`) |
| `insight` | read | Live | `sql` (one SELECT) |
| `activity` | read | Live (Ephemery) | `wallets[]?` (kind `payer`), `direction?`, `counterparty?` (kind `payee`), `unsynced?`, `since?` (`7d` `24h` `30m` `2w` `YYYY-MM-DD`), `limit?` (at most 500) |
| `rate` | read | Parsed | `base`, `quote`, `amount?` |

"Parsed" intents are validated by the engine and answered `unsupported`; the pipeline emits them today and only the engine changes when they go live.

Every request also gets the envelope from the gate: `requested_at` (unix seconds of the user's message) and `meta` (section 9 IDs; see GATE.md).

### `intents.py` rules (mirroring `policy-engine/engine/src/input/`)

- Names: `^[a-z0-9 _-]{1,32}$`, trimmed, lowercase (stricter than the engine on purpose).
- Payees: `0x` + 40 hex (EIP-55 if mixed case), an ENS name (lowercase `.eth`, labels of `[a-z0-9-]`, 1-63 chars, no `-` at either end, ≤ 255 bytes) or a name. Anything else with a dot is refused.
- Amounts: decimal strings, > 0, ≤ 18 decimals, never numbers, no exponent.
- Assets: `^[A-Z0-9]{1,11}$`.
- Parallel lists the same length, 1-100, no repeated payee (case-insensitive).
- `recurring`: real dates, counts 1-1000, `amounts[i] <= caps[i]`, batch_payer-only options refused with 7702.
- `directory`: 1-20 changes; caps `"none"` or an amount; at least one cap for `*_set_cap`; `payee_add` takes `address` or `ens`, exactly one, and `name` may be left out only with `ens`.
- `request`: create needs `wallet`, `counterparty`, `amount` and refuses `id`; `mark_paid`/`cancel` take only `id` (integer ≥ 1); no `memo`.
- `wallet`: `action` `add` and a `name` with no spaces; nothing else (no file, path or password).
- `status.sections` includes `requests`.
- `mandate`: `revoke` takes no mandates, others need some; `pay_missed` only with `resume`; refs are payees or `#<digits>`.
- `settings`: one `action`, nothing else (a `password` field is refused). `preferences`: at least one field.
- `deposit` (`rotate` takes no other field), `tx_control` (`clear_pending` takes no `target`), `network` (`calibrate` takes no `rpc` or `url`), `history`, `insight`, `activity`, `rate`: as the engine's parsers.
- `meta`: ids `100`-`999`, ≤ 32 entries, scalars or lists of ≤ 16 scalars, strings ≤ 8 KiB, ≤ 32 KiB total.
- `parse_output()` errors name the path and rule, never the value.

`pipeline-outputs/schema/<intent>.schema.json` is generated from these models (`uv run python -m pipeline.catalog.export`; `--check` in the test suite).

## Field kinds and untrusted policy (`spec.py`)

| Kind | A literal from the P-LLM must be |
|---|---|
| `payer` | a wallet the engine lists |
| `payee` | a name the user typed, an ENS name the user typed whole (`alice.eth` is not grounded by `bob.alice.eth`), `#<id>` the user typed, or an `<ADDR_n>` token the user typed |
| `request_id` | a number the user typed, or one in a `query context` request label (`alice #3: ...`) |
| `amount` | a number the user typed (unit conversion allowed), else confirmed by the user |
| `typed` | text that appears in the user's messages (tx hashes, URLs, RPC names, new payee names); `"stuck"` allowed |
| `asset` | `"ETH"`, or a token symbol the user typed as a word or after a number (`usdc`, `usdt`, `20usdt`): `pay.assets`, `request.asset` (D110, D112). Token caps are `usdc_*` / `usdt_*` amount fields beside the ETH ones (D111, D112) |
| `free` | anything the model shape allows (enums, dates, tags, SQL, sections) |
| `directory` | each change's fields checked with `DIRECTORY_CHANGE_FIELDS` |

| Untrusted policy | Value read from a document |
|---|---|
| `never` | refused: `E_FLOW_BLOCKED` |
| `confirm` | shown with its source and taint, used only after the user says yes |
| `free` | allowed (only `pay.tags`, a suggestion the engine labels as such) |

`confirm` fields: `pay.payees`, `pay.amounts`, `recurring.payees`, `recurring.amounts`, `recurring.starts`, `recurring.caps`, `request.counterparty`, `request.amount`. Everything else is `never`, including every field of `directory`, `settings`, `preferences`, `mandate`, `deposit` and `tx_control` (D65), so a document can never become a saved payee or change a setting, a preference, a mandate, a deposit or a transaction.

## Tools

See INTERPRETER.md. `fetch_web("$web1")` is available and takes a handle only (D44); `parse_document` also takes `$pasteN`.

Condition handles (`ToolSpec.condition`, D50): `read_balance(wallet)` (kind `payer`, default wallet when left out), `weekly_left(payee)` (kind `payee`) and `insight_value(sql)` (kind `free`, one SELECT). `CONDITION_ARGS` maps each to its read and argument kind; `render()` lists them under CONDITIONS, not TOOLS.

## Schema field types (for `qllm_extract`)

| Type | Q-LLM returns | Code check (`schema_types.coerce`) |
|---|---|---|
| `address` | the address as written | `0x`+40 hex, EIP-55 if mixed case, **appears verbatim in the chunk**; checksummed |
| `eth_amount` | `"2.5 ETH"`, `"300 gwei"`, `"1000 wei"` | number + unit **next to each other in the chunk**; whole wei; converted to decimal ETH |
| `decimal` / `integer` | the number | plain positive number, appears in the chunk |
| `date` | `YYYY-MM-DD` | real date |
| `name` / `text` | short text | NFKC, control characters and mask tokens removed, ≤ 64 / 200 chars |
| `boolean` | true/false | JSON boolean |
| `enum` | one of `values` | exact member |

A required field missing or failing its check drops the record; an optional one becomes `null`. An address next to an injection attempt (`suspect_addresses` from the scan) drops the record.

## Adding an intent or a tool

1. Intent: its row in reference/PIPELINE-OUTPUT.md first (with the engine owners), examples in `pipeline-outputs/valid` and `invalid`, a model in `intents.py` and `MODELS`, an `IntentSpec` in `spec.py` with kinds and untrusted policy for each field, `uv run python -m pipeline.catalog.export`, tests.
2. Tool: a `ToolSpec` in `spec.py`, a `_tool_<name>` method in `runtime.py` that returns `Tracked` values with the right provenance (`untrusted` for anything read from outside), tests in `tests/interpreter/`.
3. The `adding-a-utility` skill has the checklist.
