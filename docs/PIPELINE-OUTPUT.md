# Pipeline Output Format

The format of the file the pipeline writes and the policy engine reads. This is the only interface between the two components, and this file is its only full statement. Other docs link here instead of copying it.

"Contract" in this repo's older docs means this interface, not a smart contract. Nothing here is deployed on chain.

| | |
|---|---|
| **Writer** | Pipeline (Python, pydantic models; code on `f0101_pllm` under `pipeline/`, not on `main` yet) |
| **Reader** | Policy engine (Rust, `policy-engine/engine/src/input/`) |
| **Transport** | One request per `submit` message on the engine daemon's socket, `/run/policy-engine/engine.sock` ([ENGINE-SOCKET.md](ENGINE-SOCKET.md), D72): `{"type":"submit","id":...,"request":<this JSON>}`. The engine answers with prompts the client shows the user (approval card, passwords) and one `done`. Reads are intents too (`status`, `history`, `insight`, `activity`, `rate`; 3.5, 3.9, D91), sent as `submit` and answered without a card. The model's grounding is `query context` (section 8). Example requests are in `pipeline-outputs/valid/` (`pay.json` and the rest). The spool (D59, D60) was removed in D73. |
| **Trust** | Untrusted. An LLM shaped it. The engine re-validates every field and never shows its raw text on the approval screen. |

Status labels used below:

- **Live:** on `main` and enforced by the engine today.
- **Parsed:** the engine validates it fully, records it, and answers `done` code `unsupported` with `data: {"intent"}` (nothing is sent). The pipeline may emit it now; when the engine implements it, only the engine changes (D91).
- **Proposed:** agreed direction, not implemented. Don't emit it until the engine accepts it.

---

## 1. Shared field rules (Live)

The rules for `payer`, a payee and an amount, used by every intent (section 2). Each element of `payees` follows the `payee` rules and each element of `amounts` the `amount` rules.

**Retired shape:** the first format, `{ "payer", "payee", "amount" }` with no `intent`, is no longer accepted. The engine rejects it as "missing or invalid intent" (D30). One payee is now `pay` with lists of one.

| Field | Type | Rules |
|---|---|---|
| `payer` | string | A wallet name from the user's payer list. Name rules below. Never an address. |
| `payee` | string | A name **or** an address, classified by prefix (below). |
| `amount` | string | Decimal ETH, more than zero, at most 18 decimals. A JSON string, never a number (floats lose precision). In a payment or request whose asset is a token (3.3, policy engine D187, D188) it is in that token instead, with at most its decimals (USDC, USDT: 6). |

- **Every field an intent lists is required** unless section 3 marks it optional. Any other field is rejected (`#[serde(deny_unknown_fields)]`).
- **Every intent also carries the envelope** (2.1 rules 9 and 10): `requested_at`, required, and `meta`, optional.
- **The top level is one JSON object.** Arrays, multiple objects and a trailing second document are rejected.

### `payee` classification

- **Starts with `0x` or `0X`:** an address. It must be exactly 40 hex characters, either valid EIP-55 or all lowercase. A malformed value is **rejected**, never treated as a name (D5, D25).
- **Contains a `.`:** an ENS name (policy engine D106). Only ASCII `.eth` names, which the engine trims and lowercases first (so `Alice.ETH` is accepted): labels of `[a-z0-9-]`, 1 to 63 characters each, no `-` at either end, at most 255 bytes in all; anything else with a dot is rejected, never looked up. The engine uses a payee saved from that name (its address kept from when it was saved, on any network), or looks the name up on Sepolia's ENS; on another network an unsaved name is answered `unsupported`. The card shows the address it resolved to and whether the address's primary name agrees.
- **Otherwise:** a name.

### Name rules (`payer`, and `payee` when it is a name)

- 1 to 32 characters after trimming, matching `[a-z0-9 _-]`.
- Compared case-insensitively and never fuzzy-matched.
- A name never holds a `.`, so an ENS name such as `alice.eth` is never a payee name; it is classified as ENS above.
- The engine trims and lowercases before checking, so it accepts `Savings`. The pipeline must still emit the canonical form (trimmed, lowercase); its pydantic pattern below is stricter on purpose.

### What the engine does with it

`input::parse_full` turns the file into a `types::Parsed` (`request`, `requested_at`, `meta`). `request` is one of `Pay`, `Recurring`, `Directory`, `PaymentRequest`, `Declared` and `Read`, each payee classified as a `PayeeRef` (`Name`, `Address` or `Ens`) and each amount in wei. Resolution, caps and the approval screen follow (see [policy-engine/ARCHITECTURE.md](policy-engine/ARCHITECTURE.md#flow)).

### Pipeline side

The pipeline emits this shape: `PayOutput` and the other intent models in `pipeline/catalog/intents.py`, checked against every file in `pipeline-outputs/valid` and `invalid` by `pipeline/tests/catalog/test_contract.py`. The old shape `{payerAddress, payeeAddress, amount}` from the early pipeline branches is gone ([I1](policy-engine/ISSUES.md), resolved in ee41061).

---

## 2. Managing more than one format (Live)

New features need new shapes: paying several payees at once, and recurring payments (`f02_recurring`). Each shape is identified by a required **`intent`** field, and both take their payees as parallel lists (2.4).

```json
{ "intent": "pay",       "payer": "savings", "payees": ["alice", "bob"], "amounts": ["1.0", "0.5"] }
{ "intent": "recurring", "payer": "savings", "payees": ["alice", "bob"], "amounts": ["0.1", "0.25"],
  "starts": ["2026-12-01", "2026-12-15"], "every": ["week", "month"], "counts": [4, 6],
  "caps": ["0.15", "0.25"] }
```

Full examples are in [`pipeline-outputs/valid/`](../pipeline-outputs/valid/), and files that must be rejected are in [`pipeline-outputs/invalid/`](../pipeline-outputs/invalid/). Field rules are in section 3.

### 2.1 Rules

1. **`intent` is required.** A file without it is rejected, never read as `pay`. A silent default would let a malformed recurring request run as a one-off payment.
2. **The set of intents is closed.** The engine rejects an unknown intent with `unknown intent "<value>"` and never guesses the nearest one.
3. **Each intent has its own strict shape.** Its fields are listed in section 3, and anything else is rejected. The tag and the fields must agree: `"intent": "pay"` plus an `every` field fails, so a wrong tag can't quietly pick the wrong flow.
4. **Values:** lowercase `snake_case` ASCII, for example `pay`, `recurring`, `tx_control`. The name says what the request does, not which branch built it.
5. **Shared fields mean the same thing everywhere.** `payer` follows section 1's rules in every intent. Each element of `payees` follows section 1's `payee` rules, and each element of `amounts` follows its `amount` rules. A new intent reuses these fields instead of inventing `to`, `recipient` or `value`.
6. **No optional fields with hidden defaults.** If a field matters to the policy, the pipeline states it. (An explicitly optional field is fine when its absence has one obvious meaning, documented in section 3.)
7. **One file holds one request.** A request may cover several payees through its lists (2.4). It is still one request from one payer, with one approval.
8. **Pipeline-internal outcomes never reach the engine.** A clarification question (`AskClarification` in the planner) is handled inside the pipeline. The pipeline writes no file in that case.
9. **`requested_at` is required on every intent:** when the user sent the prompt, as integer unix seconds UTC. Every request made from one prompt carries the same value. The engine refuses a request more than 600 s older than its clock, or more than 60 s ahead of it, with code `stale`, so a payload held in a queue or replayed can't run long after the user asked (D91). It became required in the contract freeze before the pipeline merged (I1), so no intent's version changed.
10. **Named field or meta.** If the engine's behaviour or the approval card depends on a value, it is a named field of the intent (section 3). Anything else the pipeline wants recorded goes in the optional top-level `meta` object, keyed by numeric IDs (section 9). The engine stores meta with the request and never branches on it, shows it on the card or repeats it in `done.message`. When the engine starts to need a meta value, the value is **promoted**: it becomes a named field of that intent and its ID is marked `promoted → <intent>.<field>`, never reused.

### 2.2 Why `intent` and not a numeric contract or output ID

| | `intent` | Contract ID (`"contract_id": 3`) |
|---|---|---|
| Readable | Says what the request does | Has to be looked up |
| LLM mistakes | A wrong tag fails against the strict shape (rule 3) | A wrong number is easier to emit and harder to spot |
| Maps to policy | One intent per Cedar action (`pay` → `Action::"send"`) | Needs a separate table |
| Versioning | Kept separate (2.3) | Mixes "what" with "which version" |

### 2.3 Versioning an intent

- **Additive changes** (a new optional field whose absence keeps today's behaviour) don't need a version. Both sides ship it in the same PR or the engine first.
- **Breaking changes** (renaming, removing or retyping a field, or changing what a value means) add a `"version"` integer to that intent. From then on it is required for that intent. Version 1 is the shape before the field existed. After the first breaking change, every file of that intent states its version, including `"version": 1` for the old shape. The engine supports a stated list of versions per intent and rejects everything else.
- **Don't add `version` before the first breaking change.** Until then the intent name alone identifies the shape.
- **Prefer a new intent over a new version** when the meaning changes, not just the layout (`pay` and `recurring` are separate intents, not versions of each other).

### 2.4 Parallel lists (several payees)

`pay` and `recurring` take their payees as a list. Every field that belongs to one payee is a list too, and the element at index `i` of each list belongs to `payees[i]`.

1. **Every list in a file has the same length**, at least 1. If the lengths differ, the whole file is rejected. The engine never truncates a list, pads it, or reuses a value from another index.
2. **One payee is a list of one.** There is no separate single-payee shape inside `pay` or `recurring`; paying several targets is the same intent with more elements.
3. **`payer` stays a single name.** One wallet pays every entry in the file.
4. **A payee appears at most once per file.** A repeat of the same name, or of the same address in any case, is `bad_request` at parse. A name (or an ENS name) and the address it resolves to are caught after resolution, with `duplicate_payee`. A duplicated entry would otherwise pay twice, or split one payment to get under a per-transaction cap.
5. **At most 100 payees per file** (`input::MAX_PAYEES`, D50; was 10 in D30). A longer file is rejected as a whole. 100 always fit one batch transaction, so mode B (D46) is not expected to be refused for size; if the chunk's gas estimate exceeds one transaction's limit the request is `bad_request`. The pipeline's model must allow the same (I24).
6. **Parsing can't catch lists in the wrong order.** Two lists of the same length that the LLM misaligned (Bob's amount at Alice's index) still parse. The approval screen must show each payee next to its own amount (and schedule), so the user is the check.

---

## 3. Intent registry

One registry for everything the pipeline can ask: actions (a card or a confirm) and reads (no card). Every intent is sent as `submit`; there is no other way to change anything (the `admin` message is gone, policy engine D135). A row is added when the intent's shape is agreed, before code depends on it. **Parsed** rows are validated in full and answered `unsupported` (D91).

Three words name what the user keeps in the engine, and each has its own intent:

| Term | Intent | What it is | Members | Policy password |
|---|---|---|---|---|
| **Directory** | `directory` (3.2) | The phonebook: named records the approval card and Cedar read | payees, their caps, tags | Per change, 3.2 |
| **Settings** | `settings` (3.7) | Sensitive, system-wide switches, rarely changed mid-session | the policy password, pipeline reads | To loosen; never to tighten |
| **Preferences** | `preferences` (3.7) | Defaults set once and changed later. Most decide how an allowed payment is carried out; the unsaved-payee rule and the cool-off (D206, D207) decide whether one needs the policy password | batching mode, recurring method, watchdog, speed-up limit, unsaved payees, new-payee cool-off | To save a new default; turning the watchdog on needs none. A one-off pick on the `mode` prompt needs none (D123) |

Every row also takes the envelope: `requested_at` (required) and `meta` (optional), rules 9 and 10.

**Actions:**

| Intent | Status | Fields (all required unless noted) | Engine module | Cedar action | Owner |
|---|---|---|---|---|---|
| `pay` | Live | `intent`, `payer`, `payees[]`, `amounts[]`; optional `tags[]` (3.3), optional `assets[]` (3.3: ETH, USDC or USDT per payment, D187, D188) | `input/pay.rs` | `send` (once per payee) | f01_pay |
| `recurring` | Live (daemon, D85; `batch_payer` D87) | `intent`, `payer`, `payees[]`, `amounts[]`, `starts[]`, `every[]`, `counts[]`, `caps[]`; optional `method`, `deposit_cycles`, `align_days`, `skip_missed`; optional `tags[]` and `assets[]` (Parsed when any tag is set or any asset isn't ETH) | `input/recurring.rs` | `send` per mandate: the amount against the tx cap, the worst week against the weekly cap | f02_recurring |
| `directory` | Live (engine; was `config`, D135) | `intent`, `changes` (a list of objects, not parallel lists; 3.2) | `input/directory.rs` | None: user approval, plus the policy password where 3.2 says (D71) | f03_engine_refactor |
| `request` | Live (daemon, D102) | `intent`; optional `action` (`create`, the default, `mark_paid` or `cancel`). `create`: `wallet`, `counterparty`, `amount`, optional `asset`. `mark_paid`, `cancel`: `id` only (3.6) | `input/request.rs` | None: a confirm | policy-engine-daemon-intents-request |
| `swap` | Parsed | `payer`, `sell`, `buy` (asset symbols, different), `exact` (`"sell"`: `amount` is what is sold; `"buy"`: what is bought), `amount` | `input/declared.rs` | `send` (planned) | policy-engine-daemon-intents |
| `mandate` | Live (D135) | `payer`, `action` (`pause`, `resume`, `cancel`, `revoke`), `mandates[]` (a payee name, address or ENS name, or `"#<id>"`; required for all but `revoke`, refused with `revoke`, which ends every mandate of the wallet), optional `pay_missed` (`resume` only, default false). How references resolve: 3.8 | `input/declared.rs` | None: an `approve` card | policy-engine-daemon-intents |
| `deposit` | Live (D135) | `payer`, `action` (`fund`, `withdraw`, `rotate`); `fund`: `deposit` and/or `gas` (amounts); `withdraw`: `amount` (an amount or `"all"`), optional `sweep_gas`; `rotate` (a new executor key for the wallet's RecurringPayer): no other field. 3.8 | `input/declared.rs` | None: an `approve` card | policy-engine-daemon-intents |
| `tx_control` | Live (D135) | `action` (`speed_up`, `cancel`, `clear_pending`); `speed_up`, `cancel`: `target` (`"stuck"`: the pending payments on the active network, listed for the user to pick; or a `0x` hash of 64 hex the user typed); `clear_pending`: no `target`. 3.8 | `input/declared.rs` | `speed_up`, `cancel`: an `approve` card. `clear_pending`: a `confirm` per payment, the policy password once (ENGINE-SOCKET) | policy-engine-daemon-intents |
| `network` | Live | `action` (`use`, `add_rpc`, `remove_rpc`, `calibrate`), `network` (`sepolia`, `ephemery`, `hoodi` or `anvil`; parsed under the name rules, an unpinned name is `bad_request` when it runs), optional `rpc` (a provider name; required for `add_rpc` and `remove_rpc`; with `use`, switches through that provider), `url` (`add_rpc` only, `http(s)://`, at most 512 bytes, no whitespace). `calibrate` takes neither `rpc` nor `url`, and `network` must be the active network (`bad_request` otherwise) | `input/declared.rs`, `daemon/net.rs` | `use`, `remove_rpc`: a confirm naming the network and provider, then the provider's chain ID is checked (`bad_rpc` if wrong or unreachable); `add_rpc`: the policy password, no confirm. `calibrate`: no prompt, no password; measures that chain's gas on an anvil fork (minutes), `data: null`. An unknown provider is `not_found`; presets and `startup` can't be removed (`bad_request`). `data`: `{network, chain_id, rpc}`, `null` for `remove_rpc`. Refused as a `sequence` step | policy-engine-daemon-networks |
| `wallet` | Live | `action`: `add` (an existing Foundry keystore the user picks on the engine's prompt; the engine never creates a wallet), `lock` (nothing is signed for it until `unlock`; no password; D225), `unlock` (the policy password), `move_out` (a locked wallet's ETH, USDC and USDT to another of the user's wallets picked on the engine's prompt, and its EIP-7702 delegation removed; D225) or `add_ledger` (the first account of the Ledger plugged in, its address shown on the device; D226). `name` (the new wallet's name, section 1's name rules without spaces: it becomes the keystore file's name). Answers: `exists` (name or address already a wallet), `no_password`, `wrong_password`, `declined`, `bad_request` (32 wallets, a keystore over 8 KiB). Nothing else: no file, path, password or key, so the model can never choose which keystore is added | `input/declared.rs`, `daemon/wallet.rs` | None: a confirm and the policy password, then the keystore prompts (policy engine D105) | policy-engine-daemon-features |
| `settings` | Live (D135) | `action`: `change_password`, `allow_reads`, `deny_reads` or `unflag` (D138). Nothing else. One per request, and alone: never a `sequence` step or one of several requests from one prompt (3.7) | `input/declared.rs`, `daemon/settings.rs` | None: the policy password (3.7) | wallet-engine-admin-messages |
| `preferences` | Live (D135) | Optional `batch_mode` (`A`, `B`, `B.1`, `B.2`, `ask`), `recurring_method` (`7702`, `batch_payer`, `ask`), `watchdog` (bool), `speedup_limit` (`economy`, `normal`, `express`; D139), `tor` (bool; D185), `unsaved_payees` (`allow`, `password`, `block`; D206), `payee_cooloff_hours` (0-168; D207); at least one (3.7) | `input/declared.rs`, `daemon/settings.rs` | None: a confirm, then the policy password once if any change needs it (3.7) | wallet-engine-admin-messages |

**Reads** (no card, no lock; answered by `done.data`; refused while pipeline reads are off, D70):

| Intent | Status | Fields (all optional) | `done.data` |
|---|---|---|---|
| `status` | Live | `sections[]` (`wallets`, `caps`, `mandates`, `deposits`, `pending`, `settings`, `tags`, `payees`, `requests`, `retired`; absent = all), `payees[]` (names, addresses or ENS names: narrows the per-payee sections to them; a name, or an ENS name, that isn't a saved payee is `refused`) | An object keyed by section (3.5) |
| `history` | Live | `since`, `until`, `month`, `tags[]`, `payee`, `status`, `limit`, `direction` (`in`, `out`, `all`; absent = `all`; D148): the `query log` filters (ENGINE-SOCKET: `since` also `30m` and `YYYY`; `status` one of `pending sent reverted confirmed abandoned dropped`). They are checked when the read runs, so an unreadable filter is `refused`, not `bad_request` | History rows, as `query log`. On Ephemery also the stored chain transfers the engine didn't send (`source: "chain"`, D147). `direction: "in"` lists money received (chain rows only); `"out"` the payments, the engine's and the chain's |
| `insight` | Live | `sql` (required): one `SELECT` over the sandbox (section 8), which includes `chain_transfers` and the view `all_transfers` (every transfer of the user's addresses once, this wallet's and other apps'; spending and counts read it; `counterparty` is the saved name, else the address, and `tag` the engine payment's tag) (D147, D148). Refused (`refused`): an aggregate with no `GROUP BY` under `ORDER BY ... LIMIT` (it would be the all-time total, not the last N rows), and a Unix-seconds column compared with text (`at >= datetime(...)`, always false); the message carries the rewrite (D148). The user's question goes in meta 700 | `{columns, rows, truncated}`, as `query sql` |
| `activity` | Live (Ephemery only, D145) | `wallets[]` (wallet names; absent = all), `direction` (`in`, `out`, `all`; absent = `all`), `counterparty` (a name or address), `unsynced` (bool: only transfers the engine's history lacks), `since` (`7d`, `24h`, `30m`, `2w` or `YYYY-MM-DD`, UTC), `limit` (default 50, at most 500) | `{network, chain_id, source, indexer, warning, wallets, rows, unsynced, requests_matched, truncated}` from the chain indexer (3.9) |
| `rate` | Live | `base`, `quote` (required, asset symbols, not the same), `amount` (human units of `base`; absent = a fixed size: 0.01 ETH, 10 USDC or 10 USDT) | `data`: `{base, quote, amount_in, amount_out, effective_rate, source, route, fee_tier, chain_id, fetched_at}` from Uniswap V3 on Sepolia (QuoterV2 via `cast call`), no card. `effective_rate` is `quote` per `base`, fee and price impact included (not a spot price), truncated to 18 decimals; `fetched_at` is RFC 3339 UTC. A read may come from a 15 s cache. ETH, USDC and USDT are supported for lookup. An unpinned asset or another network is `unsupported` with the reason; the same asset twice or too many decimals is `bad_request`; no usable pool, pools more than 5% apart or an RPC failure is `refused` (policy engine D143) |

**Typed commands are shortcuts, not a second door (D135).** The wallet's slash commands (`/set password`, `/allow reads`, `/batch mode B.1`, `/clear pending`, ...) skip the model and build the same intents locally. Nothing is typed-only: every change the user can type, a prompt can ask for, and the engine's own prompts (a confirm, the policy password, an `approve` card with the keystore password) are what guard it, since the engine can't tell who wrote a request. What the model never handles is secrets: passwords and keystore files are prompts the user answers, never request fields.

**Several requests from one prompt.** Independent parts are one `submit` each, sharing meta 200 (prompt id) with 201 (part) and 202 (parts); each succeeds or fails on its own. Dependent parts (add a payee, then pay them) are one `sequence` (ENGINE-SOCKET). A `settings` request must be the prompt's only request: the pipeline's release gate refuses a plan that mixes it with anything else, and tells the user which change has to be sent on its own (pipeline D65). The engine refuses it as a `sequence` step too. `preferences` may share a prompt ("set batch mode B.1, then pay alice and bob").

**Conditions are the plan's, not the engine's (pipeline D50).** "If my balance is above 1 ETH pay rahul 0.5, else pay parth 0.01" is folded into the plan the model writes once: the pipeline's interpreter sends a read (`status` or `insight`), compares the value itself and submits only the chosen branch's requests. The value never goes back to the model. The engine sees ordinary requests and checks each one as usual, so a condition can never loosen a cap. In a plan with conditions, 201/202 number every request written, in branches not taken too.

**References by meaning.** The payload names things the way the user said them and the engine resolves them: a payee name stands for a mandate, `"stuck"` for a stuck payment, a provider name for an RPC. When a reference matches several things, the card lists them for the user. The model never needs IDs, hashes, URLs or balances; what it needs is in `query context`.

`[]` marks a parallel list (2.4).

### 3.1 Field rules for the list intents

| Field | Element type | Rules |
|---|---|---|
| `payees` | string | Each element follows section 1's `payee` rules: a name, or an address starting with `0x`. |
| `amounts` | string | Each element follows section 1's `amount` rules: decimal ETH, more than zero, at most 18 decimals, never a JSON number. |
| `starts` | string | Date of the first payment to that payee, `YYYY-MM-DD`. Must not be before today (UTC): the engine refuses the request (`bad_request`) when it runs (D43). |
| `every` | string | How often that payee is paid: `"day"`, `"week"` or `"month"`. Nothing else. |
| `counts` | integer | How many payments that payee gets in total, including the first. A JSON integer of at least 1; `4.0` and `"4"` are rejected. At most 1,000 (checked when the request runs, `bad_request`). |
| `caps` | string | The most any single deduction for that payee may ever be (D31). Follows section 1's `amount` rules. `amounts[i]` must not be above `caps[i]` (equal is allowed), or the whole file is rejected. Required: there is no default cap. |

Optional, once per request (not lists; policy engine D87, pipeline D4):

| Field | Type | Meaning |
|---|---|---|
| `method` | string | How the daemon pays it: `"7702"` (default: the payer's wallet holds the mandates and each payee collects, D85) or `"batch_payer"` (the payer's RecurringPayer holds a deposit and the engine's executor key pays each cycle as it falls due). Nothing else. The daemon still asks the user before the card and the user's pick wins; a pick that differs drops the other method's fields (D123). |
| `deposit_cycles` | integer | `batch_payer` only. Deposit this many cycles per payee now (at least 1; a payee with fewer cycles gets all of them deposited); absent = the whole schedule. |
| `align_days` | integer | `batch_payer` only. Pay a cycle up to this many days early so nearby cycles share a run: 0 to 31, default 0. The weekly cap counts every cycle one run can pay, so a larger value may need the policy password (policy engine D107). |
| `skip_missed` | boolean | `batch_payer` only. Of the cycles overdue at a run, pay only the latest and skip the rest for good. Default false. |

With `method` absent or `"7702"`, any of the other three makes the file invalid.

For `recurring`, element `i` reads as: pay `amounts[i]` to `payees[i]` on `starts[i]`, then every `every[i]`, `counts[i]` times in all, and never more than `caps[i]` in one deduction. Each payee can have its own schedule.

Answers for `recurring` (I10, resolved): days are UTC; `every` accepts `"day"`, `"week"`, `"month"`, `"Nd"` (N days, 1–36,500) and `"Nm"` (N calendar months, 1–1,200). Month intervals keep the start day, clamped to the end of shorter months; `"2m"` starting 31 January is due 31 March, 31 May, etc. `counts` is at most 1,000. The user approves one card for every mandate. At approval, Cedar checks each amount against the payee's tx cap, and the worst 7-day window (cycles in a week × amount, plus what live mandates already reserve) against the weekly cap. With `method: "7702"` each payee then collects due cycles from the wallet with no further approval (D85); with `"batch_payer"` the engine's executor key pays due cycles from the deposit, with no prompt (D87, D88). A `starts` before today is refused at submit (I19, D43). The CLI's `policy-engine batch` still plans and runs mandates the old way (D57).

### 3.2 Field rules for `directory`

A `directory` request (named `config` before D135; the old name is refused as an unknown intent) proposes changes to saved payees and tags. The engine applies none of them until the user approves the whole list (the daemon's `prompt.confirm`, D71, D72). `changes` holds 1 to 20 objects. Each object's `change` field picks its kind, and unknown fields are refused.

| `change` | Fields | Needs the policy password |
|---|---|---|
| `payee_add` | `name`, then `address` or `ens` (exactly one), optional `tx_cap`, optional `weekly_cap`, optional `usdc_tx_cap`, `usdc_weekly_cap`, `usdt_tx_cap`, `usdt_weekly_cap` (in USDC and USDT, policy engine D187, D188; each token cap is given exactly when the ETH cap of the same kind is, else `bad_request`). With `ens` (an ENS name as in section 1), `name` may be left out and is the name's first label; the engine looks the name up on Sepolia only (elsewhere `unsupported`) and saves the address it resolved to, with the name (policy engine D106). With `ens` and no `name`, a first label over 32 characters is `bad_request` ("give one with name"); a failed Sepolia lookup is `bad_request`. `tx_cap` / `weekly_cap` are amounts here; `"none"` isn't accepted | Always (a saved payee looks trusted on the approval screen, D69) |
| `payee_set_cap` | `name`, then any of `tx_cap`, `weekly_cap`, `usdc_tx_cap`, `usdc_weekly_cap`, `usdt_tx_cap`, `usdt_weekly_cap` (at least one; token ones in that token, at most 6 decimals). `"none"` removes that cap; leaving a field out keeps the cap as it is. After the change each cap kind must be set in all of ETH, USDC and USDT or in none (D187, D188), else `bad_request`. A payment is checked against the caps of its own asset only | When any cap goes up or is removed |
| `payee_remove` | `name` | When the payee has a cap. The payee is retired, not deleted, and is "retiring" while a live mandate still pays it (policy engine D140) |
| `tag_add` | `name` | Never |
| `tag_link` | `payee` (name or address), `tag` (existing, or added earlier in the same request) | Never. The payee's payments default to that tag on the card (3.3) |
| `tag_unlink` | `payee` | Never |
| `tag_remove` | `name`. Hides the tag from new payments; past payments keep it. `uncategorized` can't be removed; an unknown tag is `bad_request` | Never |
| `wallet_set_cap` | `name` (a saved wallet), then at least one of `tx_cap`, `weekly_cap`, `usdc_tx_cap`, `usdc_weekly_cap`, `usdt_tx_cap`, `usdt_weekly_cap`, as `payee_set_cap`; `"none"` removes one. The wallet's own limits, over everything it sends to anyone, saved payee or not, this week on this chain (policy engine D205); like a payee's caps they are set in ETH, USDC and USDT together | When loosening (raising or removing a limit) |
| `payee_rename` (`name`, `new_name`), `tag_rename` (`name`, `new_name`) | Parsed: validated, then the whole request is answered `unsupported` | `payee_rename` always |

Names follow section 1's name rules, addresses section 1's address rules, and caps section 1's `amount` rules. If any change can't apply (an unknown payee, a duplicate name or address), the whole file is rejected before anything is shown. A successful `directory` request answers `data: null`. Wallets are added with the `wallet` intent; the policy password and pipeline reads are `settings`; batching, the recurring method and the watchdog are `preferences` (3.7).

### 3.3 Tags and assets on `pay` and `recurring`

| Field | Element type | Rules |
|---|---|---|
| `tags` | string or null | Optional parallel list (2.4): the pipeline's suggested category per payment, a name under section 1's name rules, or `null` for none. Absent = no suggestions. |
| `assets` | string | Optional parallel list: the asset per payment, a symbol of 1 to 11 letters or digits (`ETH`, `USDC`, `USDT`), uppercased. Absent = all ETH. On `pay`, `ETH`, `USDC` and `USDT` are paid (policy engine D187, D188): each `amounts[i]` is in its own asset (USDC, USDT: at most 6 decimals), a token only where the engine pins its contract (Sepolia, anvil; elsewhere `unsupported`), checked against the payee's caps in that token (3.2), and a request with any token payment goes out one transaction per payment (no batching); gas is paid in ETH. Any other symbol, and any asset other than ETH on `recurring`, is answered `unsupported`. |

**The card decides the tag, not the payload (D91).** Each payment's default is: the tag the payee is linked to (`tag_link`), else the suggestion, marked **new** if no such tag exists, else `uncategorized`. When the suggestion differs from the default, the card shows `suggested: <name>`, labelled as a suggestion. The user can switch any payment's tag on the card (an existing tag or a new name) and tick **link this payee**. New tags and links are written only when the card is approved; a decline writes nothing. `done.data.txs[]` reports each payment's `tag` and `tag_source` (`linked`, `suggested`, `created`, `chosen`, `none`). `unknown_tag` is returned only for a `directory` `tag_link` to a tag that doesn't exist; `history` filters never return it.

### 3.4 What a Parsed intent returns

`done` with `ok: false`, code `unsupported`, a message naming what isn't built yet, and `data: {"intent": "<intent>"}`. The request is recorded (section 9's tables) before the answer. A Parsed intent that fails validation is `bad_request`, as for any intent, so the pipeline's shapes are checked today.

### 3.5 `status` sections

| Section | Content |
|---|---|
| `wallets` | `[{name, address, balance_eth, balances}]`; `balance_eth` read from the chain (`null` if the call fails); `balances` is `{symbol: amount}` for each token pinned on the active network (`{"USDC": "95.5", "USDT": "100"}`, D187, D188), a failed read left out |
| `caps` | As `query caps`; `weekly_left_eth` per payee is the cap left this week. `tokens` per payee: `{"USDT": {tx_cap, weekly_cap, week_total, weekly_left}}` in that token, for each token the payee has a cap in or was paid in this week (D188) |
| `mandates`, `deposits` | As `query mandates` |
| `pending` | As `query pending` |
| `settings` | Network, its provider (`rpc`), chain ID, batching mode, watchdog, `tor` (D185), `speedup_limit` (D139), pipeline reads (true whenever reads answer), access mode, `password_set` |
| `tags` | As `query tags` |
| `payees` | `[{name, address, tag, status}]`: each saved payee with its linked tag; `status` is `active` or `retiring` (a mandate still pays it, policy engine D140) |
| `retired` | `[{name, address, status, retired_on}]`: payees the user removed, kept so a payment to their address is flagged (D140). `status` is `retired`, `retired_on` a UTC day |
| `requests` | `[{id, counterparty_name, counterparty_address, wallet, amount_eth, amount, asset, status, uri, created_at, settled_at}]` (`amount` in `asset`; `amount_eth` is `null` for a token, D188), newest first: every payment request on this network (3.6). `status` is `pending`, `paid` (as the user marked it) or `cancelled`. `payees[]` narrows it to those counterparties |

When a rate is refused because pools disagree, `data` is
`{intent: "rate", base, quote, amount_in, pool_quotes: [{fee_tier, amount_out, effective_rate}]}`
(policy engine D184). Each entry describes an individual pool. Amounts and rates use decimal
strings in human units, and `effective_rate` is null if it cannot be represented. The response
has `ok: false`, a warning in `message`, and no selected rate. A sequence preserves this data
on the refused step.

### 3.6 Field rules for `request`

Asks someone to pay the user, then closes the request as paid or cancelled. Nothing is sent
or signed; the engine records the request and builds a payment link. It doesn't watch the
chain: the user says when the payment came (D102).

`action` is optional: `create` (the default), `mark_paid` or `cancel`. A field the action
doesn't take is refused (`bad_request`).

| Field | Action | Rules |
|---|---|---|
| `wallet` | `create` | The user's own wallet that receives: section 1's `payer` name rules. Never an address. |
| `counterparty` | `create` | Who is asked: section 1's `payee` rules: a saved name, an address, or an ENS name (looked up as for a payment: Sepolia only, a failed lookup is `unknown_payee`, off Sepolia `unsupported`). |
| `amount` | `create` | Section 1's `amount` rules: decimal ETH, more than zero, at most 18 decimals, a JSON string; in the token (at most 6 decimals) with `asset` `USDC` or `USDT`. |
| `asset` | `create` | Optional symbol of 1 to 11 letters or digits. Absent = `ETH`. `USDC` and `USDT` are Live on Sepolia and anvil (D188; elsewhere `unsupported`). Anything else is answered `unsupported`. |
| `id` | `mark_paid`, `cancel` | The request's number, a JSON integer of at least 1: `done.data.id` of the create, `status` section `requests`, or `query context`'s `requests`. |

There is no `memo` field. Free text goes in `meta` (2.1 rule 10): the engine stores it and
never shows it on the card or puts it in the link.

**Create.** On approval the engine answers `done` ok with `data: {id, uri, amount_eth, amount, asset,
network, chain_id}`. `uri` is an EIP-681 link, `ethereum:<wallet address>@<chain id>?value=<wei>`;
for a token, `ethereum:<token>@<chain id>/transfer?address=<wallet address>&uint256=<atomic>`, with
`amount_eth` `null` and `amount` in the token (D188).
Declined: code `declined`. Unknown wallet: `unknown_payer`. A name that isn't a saved payee:
`unknown_payee`. A counterparty equal to the receiving wallet: `bad_request`.

**Mark paid, cancel.** A confirm names the request (number, amount, counterparty, wallet);
on approval it becomes `paid` or `cancelled` and `settled_at` is set. `paid` is the user's
word: the engine checks nothing on chain (policy engine INADEQUACIES #59). A cancelled
request's link still works if the counterparty pays it. `done` ok with `data: {id, status}`.
No such request on this network: `not_found`. Already paid or cancelled: `not_pending`.
Declined: `declined`.

### 3.7 `settings` and `preferences`

Both are Live and both carry nothing secret: a password is always typed on the engine's own prompt, never sent in a field.

**`settings`** (one `action`, no other field):

| `action` | What the engine does | `done` |
|---|---|---|
| `change_password` | Asks for the current policy password (`password` prompt), then the new one (`new_password`, 4+ characters). With none set it answers `no_password`: the first one is set only outside the socket (D90) | `data: null` |
| `allow_reads` | Asks for the policy password, whose `reason` names the change, then lets `query` and the read intents answer (D70). Already on: `ok`, nothing asked | `data: null` |
| `deny_reads` | A `confirm` naming the change, no password; then reads are refused | `data: null` |
| `unflag` | Clears the prompt guard's session flag before its 24 hours are up (policy engine D141): the policy password, whose `reason` names the change. Not flagged: `ok`, nothing asked | `data: null` |

A `settings` request must be alone: the engine answers `bad_request` for a `settings` step in a `sequence`, naming the change and saying to send it on its own; the pipeline's gate refuses the plan before it gets there (3, "Several requests from one prompt").

**`preferences`** (at least one field; each absent field stays as it is):

| Field | Values | Policy password |
|---|---|---|
| `batch_mode` | `A`, `B`, `B.1`, `B.2` (D46), or `ask` to clear the saved mode so the `mode` prompt opens with none marked (D123) | Yes, any value |
| `recurring_method` | `7702`, `batch_payer` (D87), or `ask` to clear it | Yes, any value |
| `watchdog` | `true` (stuck payments bring up a `stuck` prompt, D83) or `false` (no prompt, but a stuck payment is still reported: the `unknown_outcome` message says why, `pending` marks it `stuck`, and the next card from that wallet says it would queue behind it; policy engine D139) | Only for `false` |
| `speedup_limit` | `economy`, `normal` (the default) or `express`: the most a speed-up may raise the max fee, 2x, 4x or 8x the first send's. A speed-up past it is `over_limit`; a cancel is never capped (policy engine D139) | Only when raising it |
| `tor` | `true` (the default: the engine's RPC and indexer calls go through the local Tor proxy) or `false` (direct). Sent by the wallet's Preferences card and `tor chain on|off`; the pipeline's catalog doesn't emit it (policy engine D185) | Only for `false` |
| `unsaved_payees` | `allow` (the default: an address that isn't a saved payee is paid with the card's warning), `password` (each payment to one needs the policy password) or `block` (never paid, not even with the password: saved payees only). Written into the Cedar policy (policy engine D206) | Only towards `allow` |
| `payee_cooloff_hours` | 0 (off, the default) to 168: paying a payee saved less than this many hours ago needs the policy password. Payees saved before policy engine D207 have no saved time and never cool off | Only when shortening it |

The engine shows one `confirm` with a line per change (`batching mode: B → B.1`; `needs_password` set where the table says), then asks for the policy password once if any line needs it. A field equal to what is saved is left out of the confirm and needs nothing; if every field is, the answer is `ok` with nothing asked. `done`: `data: null`. A `preferences` request may be a `sequence` step or one of several requests from one prompt.

### 3.8 `mandate`, `deposit` and `tx_control`

These were `admin` operations before D135; the engine work behind them is unchanged (ENGINE-SOCKET for the cards and codes).

**`mandate`.** Each entry of `mandates[]` is resolved against the payer's mandates on the active network:

- `"#<id>"`: that mandate (`not_found` if the payer has none with that id).
- A payee name, address or ENS name (section 1's `payee` rules): the payer's mandates to that payee in a state the action applies to (`pause`: active; `resume`: paused; `cancel`: active or paused). None: `not_found`. More than one: a `mode` prompt lists them (`code` `#<id>`, `label` the payee, amount and schedule, `example` the next due date) plus an option `all`; `remember` is ignored.

The resolved set, without repeats, goes on one `approve` card; on approval each mandate gets its own transaction, signed with the one keystore password, in the order given. A deposit-paid mandate (id 1 000 001 and up) goes to its RecurringPayer (D87). A mandate in the wrong state named by `#<id>` is `bad_request`. `revoke` cancels every EIP-7702 mandate of the wallet and removes the delegation (two transactions, one card), as before. `done` `data`: `{tx_hashes: [...], mandates: [<mandate row>]}`, the rows as `query mandates` shows them after the change.

**`deposit`.** `fund` adds `deposit` and/or `gas` (ETH) to the wallet's RecurringPayer deposit and its executor's gas money; `withdraw` takes back `amount` (`"all"`: the whole deposit), with `sweep_gas` also returning the executor's gas money; `rotate` makes a new executor key, the payer signs `setExecutor`, and the old key sends its gas money to the new one (D88). Each is one `approve` card. `data`: `{contract, executor}`. No RecurringPayer: `not_found`; an executor run still being mined: `busy`; nothing to add or withdraw, or more than the deposit: `bad_request`.

**`tx_control`.** `speed_up` re-signs a pending payment at its nonce with higher fees; `cancel` replaces it with a 0 ETH send to the payer at its nonce. `target` is a hash the payment went out under, or `"stuck"`: the daemon's pending payments on the active network; none is `not_found`, exactly one goes straight to its card, several are listed on a `mode` prompt (`code` the hash, `label` payee and amount, `example` how long it has waited) and the user picks one. Then an `approve` card; a `speed_up` that would raise the max fee past the saved `speedup_limit` (3.7) is `over_limit` before any card, a `cancel` never is (D142). They run on the payment's own network, active or not. `data`: `{tx_hash, first_hash}`. From chat only `"stuck"` works: a typed hash looks like a private key to the pipeline's secret scan, which drops the message (pipeline INADEQUACIES 33), so a hash target comes from the wallet's `/speed up` and `/cancel`. `clear_pending` settles what the chain can answer, then asks about each payment whose nonce is used (ENGINE-SOCKET); `data`: `{settled, cleared, left, waiting}`.

### 3.9 `activity`: transfers from the chain indexer (Live, D145)

The transfers into and out of the user's wallets as the Ephemery chain indexer saw them,
including ones the engine never recorded: money the user received, and payments sent from
another client. A read: no card, no lock, refused while pipeline reads are off.

```json
{ "intent": "activity", "requested_at": 1794571200, "wallets": ["savings"],
  "direction": "in", "counterparty": "rahul", "unsynced": true, "since": "30d", "limit": 20 }
```

- **Ephemery only.** On another network the answer is `unsupported` with `data: {"intent": "activity"}`.
- `wallets[]` are wallet names (section 1's `payer` rules); an unknown one is `unknown_payer`. `counterparty` follows section 1's `payee` rules; a name must be a saved payee or one of the user's wallets, else `unknown_payee`.
- Each `rows[]` entry: `wallet`, `direction` (`in`, `out`, `self`), `tx_hash`, `block`, `time`, `from`, `to`, `counterparty`, `counterparty_name` (from the store only), `asset`, `token`, `amount_atomic`, `amount_eth` (ETH rows), `failed`, `final` (at or below the indexer's finalized block), `in_history` (the engine's history has this transfer: a payment with its hash sent from this wallet; a wallet's incoming row never is, D150), `matches_request` (the id of an open payment request this incoming ETH transfer fits: same receiving wallet, sender and amount; each request matches at most one transfer) and `summary`, a fixed-template sentence built from those fields.
- A payment request matches only a transfer not older than the request.
- `since` is a span back from now (`7d`, `24h`, `30m`, `2w`) or a UTC date (`YYYY-MM-DD`); anything else is `bad_request`.
- The engine reads ETH and token transfers only (no staking withdrawals), newest first, following the indexer's pages: without `unsynced` the newest `limit` per wallet, with it up to 5000 per wallet. `truncated` is true when more rows matched than `limit` or the indexer had more than was read (`wallets[].more`).
- The engine stores what it fetches in the history's `chain_transfers` table (D147) and answers from there; each `activity` fetches anew from a little below the last stored block.
- `unsynced` counts the matching transfers the history lacks; `requests_matched` lists `{id, tx_hash}`. Nothing is written: a request is still closed only by the user (`request` with `action: "mark_paid"`).
- The indexer is unreachable, refuses the access token, or is on another chain ID (an Ephemery reset): `indexer_unavailable`.

---

## 4. Implementation

The engine side (4.2) is implemented as described. The pipeline side (4.1) is not yet (I1).

### 4.1 Python (pipeline)

A pydantic discriminated union. `extra="forbid"` already exists on `_Strict`.

```python
MetaValue = StrictStr | StrictInt | StrictFloat | StrictBool | list[StrictStr | StrictInt | StrictFloat | StrictBool]

class _Envelope(_Strict):
    requested_at: StrictInt                          # unix seconds the user sent the prompt (2.1 rule 9)
    meta: dict[Annotated[str, Field(pattern=r"^[1-9][0-9]{2}$")], MetaValue] | None = None   # section 9

class PayOutput(_Envelope):
    intent: Literal["pay"]
    payer: str = ...
    payees: list[str] = Field(min_length=1)
    amounts: list[str] = Field(min_length=1)
    tags: list[str | None] | None = None             # 3.3; same length as payees
    assets: list[str] | None = None                  # 3.3; same length as payees

    @model_validator(mode="after")
    def same_lengths(self):
        if len(self.amounts) != len(self.payees):
            raise ValueError("payees and amounts must have the same length")
        return self

class RecurringOutput(PayOutput):
    intent: Literal["recurring"]
    starts: list[date] = Field(min_length=1)
    every: list[Literal["day", "week", "month"]] = Field(min_length=1)
    counts: list[StrictInt] = Field(min_length=1)    # each >= 1
    caps: list[str] = Field(min_length=1)            # positive-decimal validator; amounts[i] <= caps[i]
    method: Literal["7702", "batch_payer"] | None = None
    deposit_cycles: StrictInt | None = None          # >= 1; batch_payer only
    align_days: StrictInt | None = None              # 0..31; batch_payer only
    skip_missed: StrictBool | None = None            # batch_payer only
    # same_lengths also checks starts, every, counts and caps against payees

class RequestOutput(_Envelope):
    intent: Literal["request"]
    action: Literal["create", "mark_paid", "cancel"] | None = None  # absent = create
    wallet: str | None = None                        # create: required
    counterparty: str | None = None                  # create: required
    amount: str | None = None                        # create: required, positive-decimal validator
    asset: str | None = None                         # create only; absent = ETH
    id: StrictInt | None = None                      # mark_paid, cancel: required, >= 1
    # a validator refuses fields the action doesn't take

# ConfigOutput, SwapOutput, MandateOutput, DepositOutput, TxControlOutput, NetworkOutput,
# WalletOutput, StatusOutput, HistoryOutput, InsightOutput and RateOutput follow section 3 the same way.
PipelineOutput = Annotated[Union[PayOutput, RecurringOutput, ...], Field(discriminator="intent")]
```

The meta limits (section 9) are checked by the engine: at most 32 entries, strings at most 8 KiB, lists at most 16 scalars, 32 KiB in all.

The pipeline writes `PipelineOutput` with `model_dump_json()`. It never builds the JSON by hand or from LLM text directly.

### 4.2 Rust (engine)

Two-step parse. Read the object, take out the envelope (`requested_at`, `meta`), then parse the rest with that intent's strict struct. That struct declares `intent` too, so `deny_unknown_fields` still holds.

```rust
pub struct Parsed { pub request: Request, pub requested_at: u64, pub meta: Vec<(u16, String)> }

pub fn parse_full(json: &str) -> Result<Parsed> {
    let mut obj: Map<String, Value> = serde_json::from_str(json)?;      // one object
    let requested_at = obj.remove("requested_at")...;                  // required u64
    let meta = obj.remove("meta").map(|m| meta(&m)).transpose()?;      // section 9 limits
    let rest = Value::Object(obj).to_string();
    let request = match intent.as_str() {
        "pay" => pay::parse(&rest)?, "recurring" => ..., "directory" => ...,
        "request" => request::parse(&rest)?,
        "swap" | "mandate" | "deposit" | "tx_control" | "network" | "wallet" | "settings" | "preferences" => declared::parse(&intent, &rest)?,
        "status" | "history" | "insight" | "rate" => read::parse(&rest)?,
        other => bail!("unknown intent {other:?}"),
    };
    ...
}
```

`Request` has `Pay`, `Recurring`, `Config`, `PaymentRequest`, `Declared` (every Parsed intent, and a Live one with a field the engine can't run yet, such as a non-ETH asset; also the Live `network` and `wallet` intents, which the daemon runs) and `Read`.

- **Why not `#[serde(tag = "intent")]`:** its behaviour with `deny_unknown_fields` on internally tagged enums has had edge cases. The two-step parse is explicit and gives clearer errors. If it is ever swapped in, a test must prove unknown fields are still rejected.
- **Lists:** check that every list has the same length before parsing any element, then parse element by element with the shared parsers. The error names the field and index (`amounts[1]: has more than 18 decimals`).
- **Field parsers are shared.** `pay.rs` and `recurring.rs` reuse `input::name`, `input::payee`, `input::address` and `input::eth`, so the section 1 rules can't drift between intents.
- **`types::Request` becomes an enum.** `types.rs` and `main.rs` are shared files: tell the other branch's owner first and say so in the PR (AGENTS.md).
- **Approval screen:** the screen's title ("Send", "Set up recurring payment") comes from the parsed `Request` variant, never from the `intent` string or any other LLM text.
- **Cedar:** each intent gets its own action and policy. An evaluation error is a denial, as everywhere else.

---

## 5. Where things live

All example pipeline outputs live in `pipeline-outputs/` (D28).

| Path | What | Status | Owner |
|---|---|---|---|
| `docs/PIPELINE-OUTPUT.md` | This file: the human-readable spec, rules and registry | Live | Both components |
| `pipeline-outputs/valid/<intent>[-<case>].json` | Hand-written files that must parse: one per intent (`pay.json` is also the README example), plus `pay-meta`, `pay-tags`, `pay-document`, `pay-ens`, `directory-tag-link`, `directory-payee-ens`, `directory-tag-remove`, `deposit-rotate`, `network-calibrate`, `tx_control-clear-pending` and `request-address` | Live (`cargo test`) | Both |
| `pipeline-outputs/invalid/<case>.json` | Files that must be rejected, each for the reason its name gives (the test checks the error): list lengths that differ (`pay`, `recurring`, `tags`, `assets`), a duplicate payee, a recurring amount above its cap, an unknown config change, a meta ID out of range, a meta object value, a bad `swap.exact`, an unknown `status` section, `revoke` with mandates, a `wallet` request carrying a keystore path, an ENS name that isn't `.eth`, a `payee_add` with both `address` and `ens`, a `request` amount with more than 18 decimals, a `request` without `wallet`, a `request` with an unknown field, a `wallet` `create` action, the retired `config` intent, a `settings` request carrying a password, an empty `preferences`, a `clear_pending` with a `target`. The expected error substrings are in `input::tests::shared_examples` | Live (`cargo test`) | Both |
| `pipeline-outputs/schema/<intent>.schema.json` | JSON Schema for each intent, **generated** from the pydantic models (`model_json_schema()`, `uv run python -m pipeline.catalog.export`) and committed | Live | Pipeline |
| `pipeline/catalog/intents.py` | pydantic models (source of the JSON Schemas) | Live | Pipeline |
| `policy-engine/engine/src/input/` | One Rust module per intent, plus the shared field parsers | Live | Engine |

### 5.1 Tests that keep the pieces in sync

- **Pipeline CI:** every file in `pipeline-outputs/valid/` validates against `PipelineOutput`, and every file in `pipeline-outputs/invalid/` fails. Regenerating the JSON Schemas must produce no diff.
- **Engine `cargo test`:** the same two loops against `input::parse` (`input::tests::shared_examples`).
- The same example files feed both suites, so a format change that updates only one side fails a test.

### 5.2 Migration from the Live format

Steps 1, 2 and 4 are done for the engine (D30); step 3 is I1.

The pipeline isn't on `main` yet, so this is a single coordinated switch, not a long transition:

1. Agree on the `pay` row in section 3 and close I10's list-length question.
2. One engine PR: the `input/` split, a required `intent`, the list rules (2.4), the tests over `pipeline-outputs/valid/` and `invalid/`, and `pipeline-outputs/output.json` replaced by `valid/pay.json` in the README commands. Touches `types.rs`, so notify the owner.
3. The pipeline PR (resolving I1) emits `PayOutput` with `intent: "pay"` and adds the generated schema.
4. Remove the "(none)" row from section 3 and mark `pay` Live.

---

## 6. Adding or changing an intent: checklist

1. Add or edit the row in section 3 (Proposed), with every field and its rules.
2. Add the valid and invalid examples to `pipeline-outputs/valid/` and `pipeline-outputs/invalid/`.
3. Pipeline: pydantic model, union member, regenerated schema.
4. Engine: `input/<intent>.rs`, a `Request` variant, a Cedar action and policy, approval rendering. Tell the other branch's owner about the `types.rs` change.
5. Docs: a DECISIONS entry in both doc folders, and an ISSUES row in the other component's folder for its follow-up (updating-docs skill).
6. Mark the row Live when both sides are merged.

## 7. Safety rules that apply to every intent

- Testnets only. No intent carries a chain ID. Only `network` names a network or an RPC provider, and the engine accepts only its pinned testnets and checks a provider's chain ID before using it (policy-engine D92). Every other intent runs on the network the user picked.
- No intent may carry a private key, seed phrase, keystore path or password.
- Addresses are always validated (EIP-55 or all lowercase). Amounts are always decimal strings.
- Anything the pipeline adds for display (a memo, a reason) is LLM text and is never shown on the approval screen as fact.
- A parse failure stops the run. Nothing is sent.

## 8. Reading from the engine (`query`)

Reads the user asks for are intents (3, D91). `query` messages on the socket ([ENGINE-SOCKET.md](ENGINE-SOCKET.md)) remain for the pipeline's own needs: what the model must know to write a request, and the SQL schema. The answer is a `done` whose `data` holds the JSON below, or `ok: false` with code `refused`. `query` answers only while the user has allowed pipeline reads (`settings` `allow_reads`, policy password), which stays on until `deny_reads` (D70); in `setgid` access mode reads always answer (D93). Nothing here writes. Changes go through a `directory` request (3.2).

**How the model knows what to write.** Before planning, the pipeline sends `query context` and gives the model its answer, which holds names only: wallets, payees with their linked tag, tags, the network, one label per mandate (`netflix #3: 0.01 ETH/month from savings, active`; an unsaved payee shows as `(unsaved payee)`, an every-N-days mandate as `ETH/N days`), the pending-payment count and one label per open payment request (`alice #3: 0.5 ETH into savings`, D102). The payload then refers to things by those names (3, references by meaning). `query recent` gives the model the last requests' prompts and their metadata (`user`-trust meta only, section 9), so a follow-up like "do the same for bob" can be planned. Results are never returned: `recent` with `results: true` is answered `unsupported` until local inference or zkAPI billing exists.

| `query.what` | Returns |
|---|---|
| `directory` | `{"payers": [{name, address}], "payees": [{name, address}]}` |
| `caps` | `{"chain_id", "payees": [{name, address, tx_cap_eth, weekly_cap_eth, week_total_eth, weekly_left_eth, recurring_reserved_eth}]}` on the daemon's network. A cap that isn't set is `null`. The weekly total counts sent and pending payments over the last 7 days, plus `recurring_reserved_eth`: what the payee's live recurring payments can still collect this week (D85) |
| `context` | `{wallets: [name], payees: [{name, tag}], tags: [name], network, rpc, networks: [{name, rpcs: [name]}], mandates: [label], pending, requests: [label], assets: [symbol]}`, on the active network. `assets`: what a payment can be in there (`["ETH", "USDC", "USDT"]` on Sepolia and anvil, `["ETH"]` elsewhere, D188); a request label shows its asset (`kabir #4: 12.5 USDT into savings`) |
| `recent` (+ `limit`, 0 = 20, at most 100; `results`) | `[{requested_at, received_at, intent, meta: {<user-trust id>: value}}]`, newest first |
| `schema` | `{"tables": [CREATE TABLE ...], "notes": "..."}` for `transactions`, `tags`, `transaction_tags`, `mandates`, `mandate_events`, `requests`, `request_meta` (`user` ids only), `payee_tags`, `payment_requests`, `receipts`, `node_errors` and `responses` (D86, D91, D102, policy engine D103, D107) |
| `sql` (with `"sql": "<SELECT>"`) | `{"columns": [...], "rows": [[...]], "truncated": bool}`. `truncated` when over 1000 rows or 256 KiB. A value over 16 KiB is refused. `insight` with an empty `sql` is rejected at parse |

**Analytics flow (the pipeline's side):**
1. Give the model the user's question plus `query schema`, and nothing else: no documents and no data.
2. The model writes one `SELECT`. Send it as `query sql`.
3. Pipeline code shows the user the rows and the SQL itself, so they can check that it answers their question.
4. Rows never go back to the model.
5. If the model backend isn't local, warn the user before sending the prompt.

**What `query sql` refuses:**
- anything but a single `SELECT`;
- tables other than those `query schema` lists;
- functions outside a fixed list (no `load_extension`, `ATTACH`, `PRAGMA` or table-valued functions);
- queries running longer than 2 seconds.

Amounts must be summed with `amount_gwei`; the notes in `query schema` say why.

## 9. Metadata IDs (`meta`)

`meta` is an optional top-level object on every intent: `{"<id>": value}` (2.1 rule 10, D91).

- **IDs** are the strings `"100"` to `"999"`, at most 32 per request.
- **A value** is a string (at most 8 KiB), a number, a bool, or a list of at most 16 of those. Null and objects are refused, so meta stays plain to query. The whole object is at most 32 KiB.
- **An unknown ID in range is accepted and stored**, never acted on. The pipeline can add an ID with no engine change.
- **Stored** once the request ends `ok` (a refused or failed request keeps only its `requests` row, policy engine D107), one row per ID: `user` IDs in `request_meta(run_id, meta_id, value)`, every other ID in `request_meta_derived`, beside `requests(run_id, requested_at, received_at, decided_at, intent, request_sha256, approver, code)`. `requests` and `request_meta` are readable through `insight` and join to `transactions.run_id`; `request_meta_derived` is not.
- **Never reused.** A retired or promoted ID keeps its row here with its status.
- **Trust.** `user`: from the user's typed prompt, or written by the P-LLM, which sees only that prompt (CaMeL). It may go back to the model (`query recent`). `derived`: extracted by the Q-LLM from documents or the web, or fetched from outside; it never goes back to the model. An ID not listed here counts as `derived`.

| Class | Use |
|---|---|
| 1xx | Provenance |
| 2xx | Multi-part prompts |
| 3xx | Purpose, as the user said it |
| 4xx | Documents |
| 5xx | Pricing the pipeline used |
| 6xx | Safety signals |
| 7xx | Read context |
| 8xx | Unassigned, for new classes |
| 9xx | Experimental: free for any branch, meaning not stable, never promoted as is |

| ID | Meaning | Value | Trust | Status |
|---|---|---|---|---|
| 100 | Pipeline version | string | user | Assigned |
| 101 | Model that planned the request | string | user | Assigned |
| 102 | Channel: `typed`, `voice`, `extension`, `agent` (a script an external agent wrote over MCP, pipeline D88), ... | string | user | Assigned |
| 103 | | | | Unassigned |
| 104 | User's timezone (IANA name) | string | user | Assigned |
| 105 | The prompt as the user typed it. Pasted text is an attachment and never appears here | string | user | Assigned |
| 106 | The P-LLM's program for this request | string | user | Assigned |
| 200 | Prompt id, shared by every request from one prompt | string | user | Assigned |
| 201 | This request's part, 1-based | number | user | Assigned |
| 202 | Number of parts | number | user | Assigned |
| 300 | Purpose as the user said it (`"loan installment"`) | string | user | Assigned |
| 301 | | | | Unassigned (the category is the named `tags[]`) |
| 302 | Amount as said (`"$50"`) | string | user | Assigned |
| 303 | Currency as said | string | user | Assigned |
| 400 | Document kind (`invoice`, `bill`) | string | derived | Assigned |
| 401 | Document number | string | derived | Assigned |
| 402 | Due date | string | derived | Assigned |
| 403 | Issuer | string | derived | Assigned |
| 404 | Document file sha256 | string | derived | Assigned |
| 405 | Document lines the payload's values were read from, each with its reliability (9.1) | string | derived | Assigned |
| 500 | Rate the pipeline used | string | derived | Assigned |
| 501 | Pair (`ETH/USDC`) | string | derived | Assigned |
| 502 | Rate source | string | derived | Assigned |
| 503 | Rate fetched at (unix seconds) | number | derived | Assigned |
| 600 | Prompt-injection score: 1.0 if any line of the document was flagged, else the classifier's highest chunk score (0 to 1) | number | derived | Assigned |
| 601 | Input reliability: the least reliable line any document value came from (9.1) | string | derived | Assigned |
| 602 | OCR confidence | number | derived | Assigned |
| 603 | Web source host | string | derived | Assigned |
| 604 | Injection safety level the document was checked under: `easy`, `medium` or `hard` (comma-separated if several documents) | string | derived | Assigned |
| 605 | Document risk score S (0 and up; 1 or more blocks the document, so a request carries less than 1) | number | derived | Assigned |
| 700 | The user's question (`insight`, `status`, `history`) | string | user | Assigned |
| 701 | Period as said (`"last month"`) | string | user | Assigned |

The `user` IDs are `query::USER_META` in the engine; the two lists must agree.

### 9.1 Document provenance: 405 and 601

When a request uses values read from an attached document, the pipeline records where each value came from. The engine stores both IDs like any meta and does not act on them; showing them to the user before approval ("the payload was generated from these lines, which are unverified: check them") is the engine's part (policy-engine ISSUES I41; what to build: [HANDOFF-DOCUMENT-PROVENANCE.md](HANDOFF-DOCUMENT-PROVENANCE.md)). Example: `pipeline-outputs/valid/pay-document.json`.

| Reliability | Line tag | Meaning |
|---|---|---|
| `verified` | `verified` | The document's text layer and OCR of the rendered page agree; or a plain-text file (txt, md, csv), where nothing is drawn to check |
| `reliable_unverified` | `unverified` | A text layer exists and was read, but OCR could not confirm every letter or digit |
| `unreliable_unverified` | `ocr_only` | Only OCR could read it (scan, image, picture inside a PDF): nothing to check it against, so it may contain OCR mistakes |

- **405** lists every document value of the request as `<field path>:L<line numbers>(<reliability>)`, separated by `; `. Line numbers count across the whole document, from 1. Example: `"payees[0]:L12(unreliable_unverified); amounts[0]:L13(verified)"`.
- **601** is the least reliable entry of 405: `verified` < `reliable_unverified` < `unreliable_unverified`.
- Lines flagged as prompt injection are never read, so no value comes from them. Lines with hidden (white) text are read only at safety level `easy`; a value from one is `reliable_unverified`.
- **604** and **605** describe the check the document passed; the decision rules are in `docs/pipeline/new/DOCUMENT-SAFETY.md`.

