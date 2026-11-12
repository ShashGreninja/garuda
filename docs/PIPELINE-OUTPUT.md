# Pipeline Output Format

The format of the file the pipeline writes and the policy engine reads. This is the only interface between the two components, and this file is its only full statement. Other docs link here instead of copying it.

"Contract" in this repo's older docs means this interface, not a smart contract. Nothing here is deployed on chain.

| | |
|---|---|
| **Writer** | Pipeline (Python, pydantic models; code on `f0101_pllm` under `pipeline/`, not on `main` yet) |
| **Reader** | Policy engine (Rust, `policy-engine/engine/src/input/`) |
| **Transport** | One request per `submit` message on the engine daemon's socket, `/run/policy-engine/engine.sock` ([ENGINE-SOCKET.md](ENGINE-SOCKET.md), D72): `{"type":"submit","id":...,"request":<this JSON>}`. The engine answers with prompts the client shows the user (approval card, passwords) and one `done`. Saved names come from `query directory`; caps and history from `query` (section 8, D70). The legacy CLI still takes a file (`policy-engine run <file>`, engine user only); the example is `pipeline-outputs/valid/pay.json`. The spool (D59, D60) was removed in D73. |
| **Trust** | Untrusted. An LLM shaped it. The engine re-validates every field and never shows its raw text on the approval screen. |

Status labels used below:

- **Live:** on `main` and enforced by the engine today.
- **Parsed:** the engine validates it fully but refuses to run it (nothing is sent).
- **Proposed:** agreed direction, not implemented. Don't emit it until the engine accepts it.

---

## 1. Shared field rules (Live)

The rules for `payer`, a payee and an amount, used by every intent (section 2). Each element of `payees` follows the `payee` rules and each element of `amounts` the `amount` rules.

**Retired shape:** the first format, `{ "payer", "payee", "amount" }` with no `intent`, is no longer accepted. The engine rejects it as "missing or invalid intent" (D30). One payee is now `pay` with lists of one.

| Field | Type | Rules |
|---|---|---|
| `payer` | string | A wallet name from the user's payer list. Name rules below. Never an address. |
| `payee` | string | A name **or** an address, classified by prefix (below). |
| `amount` | string | Decimal ETH, more than zero, at most 18 decimals. A JSON string, never a number (floats lose precision). |

- **Every field an intent lists is required.** Any other field is rejected (`#[serde(deny_unknown_fields)]`).
- **The top level is one JSON object.** Arrays, multiple objects and a trailing second document are rejected.

### `payee` classification

- **Starts with `0x` or `0X`:** an address. It must be exactly 40 hex characters, either valid EIP-55 or all lowercase. A malformed value is **rejected**, never treated as a name (D5, D25).
- **Otherwise:** a name.

### Name rules (`payer`, and `payee` when it is a name)

- 1 to 32 characters after trimming, matching `[a-z0-9 _-]`.
- Compared case-insensitively and never fuzzy-matched.
- ENS names such as `alice.eth` are rejected (the `.` fails the character set).
- The engine trims and lowercases before checking, so it accepts `Savings`. The pipeline must still emit the canonical form (trimmed, lowercase); its pydantic pattern below is stricter on purpose.

### What the engine does with it

`input::parse` turns the file into a `types::Request` variant (`Pay` or `Recurring`), each payee classified as a `PayeeRef` and each amount in wei. Resolution, caps and the approval screen follow (see [policy-engine/ARCHITECTURE.md](policy-engine/ARCHITECTURE.md#flow)).

### Known mismatch

The planner on `f0101_pllm` (`pipeline/pllm/schema.py`, `TransferOutput`) and the `f0101_ocr` and `cli_input` branches still emit the old shape `{payerAddress, payeeAddress, amount}`. The engine rejects it. Tracked as [I1](policy-engine/ISSUES.md). The target pydantic model is `PayOutput` in section 4.1.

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
4. **Values:** lowercase `snake_case` ASCII, for example `pay`, `recurring`, `batch_pay`. The name says what the request does, not which branch built it.
5. **Shared fields mean the same thing everywhere.** `payer` follows section 1's rules in every intent. Each element of `payees` follows section 1's `payee` rules, and each element of `amounts` follows its `amount` rules. A new intent reuses these fields instead of inventing `to`, `recipient` or `value`.
6. **No optional fields with hidden defaults.** If a field matters to the policy, the pipeline states it. (An explicitly optional field is fine when its absence has one obvious meaning, documented in section 3.)
7. **One file holds one request.** A request may cover several payees through its lists (2.4). It is still one request from one payer, with one approval.
8. **Pipeline-internal outcomes never reach the engine.** A clarification question (`AskClarification` in the planner) is handled inside the pipeline. The pipeline writes no file in that case.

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
4. **A payee appears at most once per file.** Duplicates are compared after resolution, so a name and the address it resolves to count as the same payee. A duplicated entry would otherwise pay twice, or split one payment to get under a per-transaction cap.
5. **At most 100 payees per file** (`input::MAX_PAYEES`, D50; was 10 in D30). A longer file is rejected as a whole. 100 always fit one batch transaction, so mode B (D46) is never refused for size. The pipeline's model must allow the same (I24).
6. **Parsing can't catch lists in the wrong order.** Two lists of the same length that the LLM misaligned (Bob's amount at Alice's index) still parse. The approval screen must show each payee next to its own amount (and schedule), so the user is the check.

---

## 3. Intent registry

One row per intent. A row is added when the intent's shape is agreed, before code depends on it.

| Intent | Status | Fields (all required unless noted) | Engine module | Cedar action | Owner |
|---|---|---|---|---|---|
| `pay` | Live | `intent`, `payer`, `payees[]`, `amounts[]` | `input/pay.rs` | `send` (once per payee) | f01_pay |
| `recurring` | Live (daemon, D84; `batch_payer` D86) | `intent`, `payer`, `payees[]`, `amounts[]`, `starts[]`, `every[]`, `counts[]`, `caps[]`; optional `method`, `deposit_cycles`, `align_days`, `skip_missed` | `input/recurring.rs` | `send` per mandate: the amount against the tx cap, the worst week against the weekly cap | f02_recurring |
| `config` | Live (engine) | `intent`, `changes` (a list of objects, not parallel lists; 3.2) | `input/config.rs` | None: user approval, plus the policy password where 3.2 says (D71) | f03_engine_refactor |

`[]` marks a parallel list (2.4).

### 3.1 Field rules for the list intents

| Field | Element type | Rules |
|---|---|---|
| `payees` | string | Each element follows section 1's `payee` rules: a name, or an address starting with `0x`. |
| `amounts` | string | Each element follows section 1's `amount` rules: decimal ETH, more than zero, at most 18 decimals, never a JSON number. |
| `starts` | string | Date of the first payment to that payee, `YYYY-MM-DD`. Must not be before the day the user approves: `batch` refuses a mandate whose start is before today (UTC) on its first run (D43). |
| `every` | string | How often that payee is paid: `"day"`, `"week"` or `"month"`. Nothing else. |
| `counts` | integer | How many payments that payee gets in total, including the first. A JSON integer of at least 1; `4.0` and `"4"` are rejected. |
| `caps` | string | The most any single deduction for that payee may ever be (D31). Follows section 1's `amount` rules. `amounts[i]` must not be above `caps[i]` (equal is allowed), or the whole file is rejected. Required: there is no default cap. |

Optional, once per request (not lists; policy engine D86, pipeline D4):

| Field | Type | Meaning |
|---|---|---|
| `method` | string | How the daemon pays it: `"7702"` (default: the payer's wallet holds the mandates and each payee collects, D84) or `"batch_payer"` (the payer's RecurringPayer holds a deposit and the engine's executor key pays each cycle as it falls due). Nothing else. |
| `deposit_cycles` | integer | `batch_payer` only. Deposit this many cycles per payee now (at least 1, never more than `counts[i]`); absent = the whole schedule. |
| `align_days` | integer | `batch_payer` only. Pay a cycle up to this many days early so nearby cycles share a run: 0 to 31, default 0. |
| `skip_missed` | boolean | `batch_payer` only. Of the cycles overdue at a run, pay only the latest and skip the rest for good. Default false. |

With `method` absent or `"7702"`, any of the other three makes the file invalid.

For `recurring`, element `i` reads as: pay `amounts[i]` to `payees[i]` on `starts[i]`, then every `every[i]`, `counts[i]` times in all, and never more than `caps[i]` in one deduction. Each payee can have its own schedule.

Answers for `recurring` (I10, resolved): days are UTC; `"month"` keeps the start day, clamped to the end of shorter months; `counts` is at most 1,000; each payment counts toward the weekly cap when it is sent; the user's own `policy-engine batch run` sends later payments after an approval screen; a failed send stops the run (D30, D31, and D41 on `f020202_BatchAndSend`). A `starts` before the day of a mandate's first `batch run` is refused (I19, D43). Payments made by the keeper of `f020201_smart_cont`'s hub skip the engine's caps and ledger, a known limit (I18, D45).

### 3.2 Field rules for `config`

A `config` request proposes changes to saved payees and tags. The engine applies none of them until the user approves the whole list (the daemon's `prompt.confirm`, D71, D72). `changes` holds 1 to 20 objects. Each object's `change` field picks its kind, and unknown fields are refused.

| `change` | Fields | Needs the policy password |
|---|---|---|
| `payee_add` | `name`, `address`, optional `tx_cap`, optional `weekly_cap` | Always (a saved payee looks trusted on the approval screen, D69) |
| `payee_set_cap` | `name`, then `tx_cap` and/or `weekly_cap` (at least one). `"none"` removes that cap; leaving a field out keeps the cap as it is | When either cap goes up or is removed |
| `payee_remove` | `name` | When the payee has a cap |
| `tag_add` | `name` | Never |

Names follow section 1's name rules, addresses section 1's address rules, and caps section 1's `amount` rules. If any change can't apply (an unknown payee, a duplicate name or address), the whole file is rejected before anything is shown. No change can touch payers, the policy password, keystores, batching settings or pipeline access: those are admin commands the user runs.

---

## 4. Implementation

The engine side (4.2) is implemented as described. The pipeline side (4.1) is not yet (I1).

### 4.1 Python (pipeline)

A pydantic discriminated union. `extra="forbid"` already exists on `_Strict`.

```python
class PayOutput(_Strict):
    intent: Literal["pay"]
    payer: str = ...
    payees: list[str] = Field(min_length=1)
    amounts: list[str] = Field(min_length=1)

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

PipelineOutput = Annotated[Union[PayOutput, RecurringOutput], Field(discriminator="intent")]
```

The pipeline writes `PipelineOutput` with `model_dump_json()`. It never builds the JSON by hand or from LLM text directly.

### 4.2 Rust (engine)

Two-step parse. Read only the tag, then parse the whole file with that intent's strict struct. That struct declares `intent` too, so `deny_unknown_fields` still holds.

```rust
#[derive(Deserialize)]
struct Envelope { intent: String }            // other fields ignored at this step

pub enum Request { Pay(PayRequest), Recurring(RecurringRequest) }

pub fn parse(json: &str) -> Result<Request> {
    let env: Envelope = serde_json::from_str(json).context("missing or invalid intent")?;
    match env.intent.as_str() {
        "pay"       => Ok(Request::Pay(pay::parse(json)?)),
        "recurring" => Ok(Request::Recurring(recurring::parse(json)?)),
        other       => bail!("unknown intent {other:?}"),
    }
}
```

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
| `pipeline-outputs/valid/<intent>[-<case>].json` | Hand-written files that must parse: `pay.json` (also the README example), `recurring.json` | Live (`cargo test`) | Both |
| `pipeline-outputs/invalid/<case>.json` | Files that must be rejected: today list lengths that differ, a duplicate payee and a recurring amount above its cap. Later also a missing or unknown intent, a tag/field mismatch, an extra field, a number amount, `0x` with a bad checksum | Live (`cargo test`) | Both |
| `pipeline-outputs/schema/<intent>.schema.json` | JSON Schema for each intent, **generated** from the pydantic models (`model_json_schema()`) and committed | Not created yet | Pipeline |
| `pipeline/.../schema.py` | pydantic models (source of the JSON Schemas) | Not on `main` | Pipeline |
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

- Testnets only. No intent may carry a chain ID, RPC URL or network name. The engine picks the network from its own pinned list (`--network`).
- No intent may carry a private key, seed phrase, keystore path or password.
- Addresses are always validated (EIP-55 or all lowercase). Amounts are always decimal strings.
- Anything the pipeline adds for display (a memo, a reason) is LLM text and is never shown on the approval screen as fact.
- A parse failure stops the run. Nothing is sent.

## 8. Reading from the engine (`query`)

The pipeline asks the engine questions with `query` messages on the socket ([ENGINE-SOCKET.md](ENGINE-SOCKET.md)). The answer is a `done` whose `data` holds the JSON below, or `ok: false` with code `refused`. `query` answers only while the user has allowed pipeline reads (`admin pipeline_allow`, policy password), which stays on until `pipeline_deny` (D70). Nothing here writes. Changes go through a `config` request (3.2).

| `query.what` | Returns |
|---|---|
| `directory` | `{"payers": [{name, address}], "payees": [{name, address}]}` |
| `caps` | `{"chain_id", "payees": [{name, address, tx_cap_eth, weekly_cap_eth, week_total_eth, weekly_left_eth, recurring_reserved_eth}]}` on the daemon's network. A cap that isn't set is `null`. The weekly total counts sent and pending payments over the last 7 days, plus `recurring_reserved_eth`: what the payee's live recurring payments can still collect this week (D84) |
| `schema` | `{"tables": [CREATE TABLE ...], "notes": "..."}` for `transactions`, `tags`, `transaction_tags`, `mandates` and `mandate_events` (D85) |
| `sql` (with `"sql": "<SELECT>"`) | `{"columns": [...], "rows": [[...]], "truncated": bool}`. At most 1000 rows |

**Analytics flow (the pipeline's side):**
1. Give the model the user's question plus `query schema`, and nothing else: no documents and no data.
2. The model writes one `SELECT`. Send it as `query sql`.
3. Pipeline code shows the user the rows and the SQL itself, so they can check that it answers their question.
4. Rows never go back to the model.
5. If the model backend isn't local, warn the user before sending the prompt.

**What `query sql` refuses:**
- anything but a single `SELECT`;
- tables other than the three above;
- functions outside a fixed list (no `load_extension`, `ATTACH`, `PRAGMA` or table-valued functions);
- queries running longer than 2 seconds.

Amounts must be summed with `amount_gwei`; the notes in `query schema` say why.
