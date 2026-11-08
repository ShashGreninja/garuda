# Pipeline Output Format

The format of the file the pipeline writes and the policy engine reads. This is the only interface between the two components, and this file is its only full statement. Other docs link here instead of copying it.

"Contract" in this repo's older docs means this interface, not a smart contract. Nothing here is deployed on chain.

| | |
|---|---|
| **Writer** | Pipeline (Python, pydantic models; code on `f0101_pllm` under `pipeline/`, not on `main` yet) |
| **Reader** | Policy engine (Rust, `policy-engine/engine/src/input.rs`) |
| **Transport** | One JSON file per request, passed as `policy-engine run <file>`. The example at the repo root is `output.json`. |
| **Trust** | Untrusted. An LLM shaped it. The engine re-validates every field and never shows its raw text on the approval screen. |

Status labels used below:

- **Live:** on `main` and enforced by the engine today.
- **Proposed:** agreed direction, not implemented. Don't emit it until the engine accepts it.

---

## 1. Current format (Live)

Exactly one shape exists today: a single ETH transfer.

```json
{ "payer": "savings", "payee": "alice",                                      "amount": "1.0" }
{ "payer": "savings", "payee": "0x0000000000000000000000000000000000000002", "amount": "1.0" }
```

| Field | Type | Rules |
|---|---|---|
| `payer` | string | A wallet name from the user's payer list. Name rules below. Never an address. |
| `payee` | string | A name **or** an address, classified by prefix (below). |
| `amount` | string | Decimal ETH, more than zero, at most 18 decimals. A JSON string, never a number (floats lose precision). |

- **All three fields are required.** Any other field is rejected (`#[serde(deny_unknown_fields)]`).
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

`input::parse` turns the file into `types::Request { payer, payee: PayeeRef, amount_wei }`. Resolution, caps and the approval screen follow (see [policy-engine/ARCHITECTURE.md](policy-engine/ARCHITECTURE.md#flow)).

### Known mismatch

The planner on `f0101_pllm` (`pipeline/pllm/schema.py`, `TransferOutput`) and the `f0101_ocr` and `cli_input` branches still emit the old shape `{payerAddress, payeeAddress, amount}`. The engine rejects it. Tracked as [I1](policy-engine/ISSUES.md). The target pydantic model for the Live format:

```python
class PayOutput(_Strict):                       # _Strict: extra="forbid"
    payer: str = Field(strict=True, pattern=r"^[a-z0-9 _-]{1,32}$")
    payee: str = Field(strict=True)             # name or 0x address; engine classifies
    amount: str = Field(strict=True)            # keep the existing positive-decimal validator
```

---

## 2. Managing more than one format (Proposed)

New features (recurring payments on `f02_recurring`, and later others) need new shapes. Each shape is identified by a required **`intent`** field.

```json
{ "intent": "pay",       "payer": "savings", "payee": "alice", "amount": "1.0" }
{ "intent": "recurring", "payer": "savings", "payee": "alice", "amount": "0.1", "every": "week", "count": 4 }
```

The `recurring` fields are an illustration only. Its owners (`f0201_recurringpipeline`, `f0202_recurringpolicy`) define them, then add them to section 3.

### 2.1 Rules

1. **`intent` is required.** A file without it is rejected, never read as `pay`. A silent default would let a malformed recurring request run as a one-off payment.
2. **The set of intents is closed.** The engine rejects an unknown intent with `unknown intent "<value>"` and never guesses the nearest one.
3. **Each intent has its own strict shape.** Its fields are listed in section 3, and anything else is rejected. The tag and the fields must agree: `"intent": "pay"` plus an `every` field fails, so a wrong tag can't quietly pick the wrong flow.
4. **Values:** lowercase `snake_case` ASCII, for example `pay`, `recurring`, `batch_pay`. The name says what the request does, not which branch built it.
5. **Shared fields mean the same thing everywhere.** `payer`, `payee` and `amount` follow section 1's rules in every intent that has them. A new intent reuses them instead of inventing `to`, `recipient` or `value`.
6. **No optional fields with hidden defaults.** If a field matters to the policy, the pipeline states it. (An explicitly optional field is fine when its absence has one obvious meaning, documented in section 3.)
7. **One file holds one request.** Multiple payments in one instruction would be their own intent (for example `batch_pay` with a list), with its own caps and approval rules.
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

---

## 3. Intent registry

One row per intent. A row is added when the intent's shape is agreed, before code depends on it.

| Intent | Status | Fields (all required unless noted) | Engine module | Cedar action | Owner |
|---|---|---|---|---|---|
| (none) | Live | `payer`, `payee`, `amount` (section 1) | `input.rs` | `send` | f01_pay |
| `pay` | Proposed | Same as the Live format, plus `intent` | `input/pay.rs` | `send` | f01_pay |
| `recurring` | Proposed, shape TBD | `payer`, `payee`, `amount`, schedule fields TBD | `input/recurring.rs` | TBD | f02_recurring |

When `pay` goes live, the first row is removed (see 5.1).

---

## 4. Implementation (Proposed)

### 4.1 Python (pipeline)

A pydantic discriminated union. `extra="forbid"` already exists on `_Strict`.

```python
class PayOutput(_Strict):
    intent: Literal["pay"]
    payer: str = ...
    payee: str = ...
    amount: str = ...

class RecurringOutput(_Strict):
    intent: Literal["recurring"]
    payer: str = ...
    payee: str = ...
    amount: str = ...
    # schedule fields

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
- **Field parsers are shared.** `pay.rs` and `recurring.rs` reuse `input::name`, `input::payee`, `input::address` and `input::eth`, so the section 1 rules can't drift between intents.
- **`types::Request` becomes an enum.** `types.rs` and `main.rs` are shared files: tell the other branch's owner first and say so in the PR (AGENTS.md).
- **Approval screen:** the screen's title ("Send", "Set up recurring payment") comes from the parsed `Request` variant, never from the `intent` string or any other LLM text.
- **Cedar:** each intent gets its own action and policy. An evaluation error is a denial, as everywhere else.

---

## 5. Where things live (Proposed)

| Path | What | Owner |
|---|---|---|
| `docs/PIPELINE-OUTPUT.md` | This file: the human-readable spec, rules and registry | Both components |
| `contracts/schema/<intent>.schema.json` | JSON Schema for each intent, **generated** from the pydantic models (`model_json_schema()`) and committed | Pipeline |
| `contracts/examples/valid/<intent>[-<case>].json` | Hand-written files that must parse, for example `pay.json`, `pay-address.json` | Both |
| `contracts/examples/invalid/<case>.json` | Files that must be rejected: missing intent, unknown intent, tag/field mismatch, extra field, number amount, `0x` with a bad checksum | Both |
| `pipeline/.../schema.py` | pydantic models (source of the JSON Schemas) | Pipeline |
| `policy-engine/engine/src/input/` | One Rust module per intent, plus the shared field parsers | Engine |
| `output.json` (root) | Kept as a copy of `contracts/examples/valid/pay.json` while the README commands still use it | Engine |

The name `contracts/` follows this repo's existing usage. If the team wants no confusion with smart contracts at all, use `pipeline-output/` instead and update this table.

### 5.1 Tests that keep the pieces in sync

- **Pipeline CI:** every file in `examples/valid/` validates against `PipelineOutput`, and every file in `examples/invalid/` fails. Regenerating the JSON Schemas must produce no diff.
- **Engine `cargo test`:** the same two loops against `input::parse`.
- The same example files feed both suites, so a format change that updates only one side fails a test.

### 5.2 Migration from the Live format

The pipeline isn't on `main` yet, so this is a single coordinated switch, not a long transition:

1. Agree on the `pay` row in section 3 (the fields don't change).
2. One engine PR: the `input/` split, a required `intent`, `contracts/examples/`, the tests and `output.json` updated. Touches `types.rs`, so notify the owner.
3. The pipeline PR (resolving I1) emits `PayOutput` with `intent: "pay"` and adds the generated schema.
4. Remove the "(none)" row from section 3 and mark `pay` Live.

---

## 6. Adding or changing an intent: checklist

1. Add or edit the row in section 3 (Proposed), with every field and its rules.
2. Add the valid and invalid examples to `contracts/examples/`.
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
