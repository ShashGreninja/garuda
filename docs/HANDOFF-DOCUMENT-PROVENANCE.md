# Handoff to the policy-engine owners: document provenance in `meta`

**From:** pipeline branch `f010103_pllm_interpreter` (2026-11-14). **Contract:** [PIPELINE-OUTPUT.md](PIPELINE-OUTPUT.md) section 9 (rows 405, 600, 601, 604, 605) and 9.1. **Tracking:** [policy-engine ISSUES I41](policy-engine/ISSUES.md), [policy-engine DECISIONS D108](policy-engine/DECISIONS.md). **Pipeline side:** [pipeline/new/DOCUMENT-SAFETY.md](pipeline/new/DOCUMENT-SAFETY.md), pipeline DECISIONS D36-D40.

## TL;DR

1. **Nothing breaks.** The new values are `meta` entries with IDs in range; the engine already accepts, stores (`request_meta`) and ignores them. No parser, type, schema or Cedar change is needed. `cargo test` passes with the new example `pipeline-outputs/valid/pay-document.json`.
2. **One thing to build (I41):** when a payment's values were read from document lines that could not be verified, show that on the approval card, from meta 405 and 601, so the user checks those values before typing the keystore password. The pipeline deliberately does **not** ask the user about this; it relies on the card.
3. **One meaning changed:** meta 600 is now "1.0 if any line of the document was flagged as prompt injection, else the classifier's highest chunk score" (it was the pipeline's old combined score). Same type (number, 0 to 1).

## What the pipeline now does with documents (context)

When the user attaches a file, the pipeline extracts it into numbered lines (numbering runs across the whole document, from 1), tags each line, runs an injection classifier over all lines and decides, per the user's safety level (easy / medium / hard), whether the document may be used. The Q-LLM then reads only the allowed lines. Values it extracts (an address, an amount) are traced to the line(s) they came from.

| Line tag | Meaning | Value read from it is labelled |
|---|---|---|
| `verified` | the PDF's text layer and OCR of the rendered page agree; or a plain-text file | `verified` |
| `unverified` | a text layer exists and was read, but OCR could not confirm every letter or digit | `reliable_unverified` |
| `ocr_only` | only OCR could read it: scanned page, image file, picture inside a PDF; may contain OCR mistakes (an address digit misread) | `unreliable_unverified` |
| `white_text` | hidden text (white, tiny, transparent, covered, invisible Unicode); read only at safety level `easy` | `reliable_unverified` |
| `injection` | flagged by the injection classifier | never read: no value comes from it |

## What arrives in `meta`

Only on requests that used values from an attached document (today: `pay`; any intent whose fields allow document values). All are `derived` trust (PIPELINE-OUTPUT section 9): not in `query::USER_META`, never returned by `query recent`. **`USER_META` does not change.**

| ID | Type | Present when | Format | Example |
|---|---|---|---|---|
| 404 | string | exactly one document used | sha256 hex of the file (existing) | `"c42abf0c…825d"` |
| **405** | string ≤ 8000 chars | a document value is in the request | `; `-separated entries `<field path>:L<line>[,<line>…](<reliability>)` | `"payees[0]:L12(unreliable_unverified); amounts[0]:L13(reliable_unverified)"` |
| 600 | number 0-1 | a document was used | see TL;DR 3 | `1.0` |
| **601** | string | with 405 | the least reliable entry of 405: `verified` < `reliable_unverified` < `unreliable_unverified` | `"unreliable_unverified"` |
| **604** | string | a document was used | safety level the document was checked under: `easy`, `medium`, `hard`; comma-separated if several documents | `"medium"` |
| **605** | number ≥ 0, < 1 | a document was used | the document's risk score S (≥ 1 means blocked, so a request never carries it) | `0.833` |

**Field paths** in 405 are the request's own field names: `payees[i]`, `amounts[i]`, `tags[i]` for `pay`; `payees[i]`, `amounts[i]`, `starts[i]`, `caps[i]` for `recurring`. For `pay`, index `i` is the payment's index, so `payees[i]` and `amounts[i]` belong to the card's `payments[i]`. The reliability `unknown` can appear if a value's line could not be traced; treat it like `unreliable_unverified`.

Full example: [`pipeline-outputs/valid/pay-document.json`](../pipeline-outputs/valid/pay-document.json).

## What to build (I41)

**Goal:** before the user approves, the card says which values came from unverified document lines.

**Where:**
- `daemon/mod.rs` `run_parsed` has `parsed.meta` (`Vec<(u16, String)>`); pass it (or the notes built from it) to `pay::run`, and to `recurring::create` if recurring payments should show it too.
- `daemon/pay.rs` `fn card(...)` builds the `Card`; its `notes: Vec<String>` already exists and the wallet and the pipeline's client both print every note. Adding note lines needs **no** `engine-proto` change.
- `types.rs` already carries `meta` in `Parsed`; no shared-file change is needed for this.

**Rules (the meta is untrusted input, like the whole request):**
1. Show something only when 601 is `reliable_unverified` or `unreliable_unverified` (or 405 is present but 601 missing or unparsable: then show a generic warning).
2. Parse 405 strictly; never print it raw. Each entry must match
   `^(payees|amounts|tags|starts|caps)\[(\d{1,3})\]:L(\d{1,6}(,\d{1,6}){0,15})?\((verified|reliable_unverified|unreliable_unverified|unknown)\)$`.
   Drop entries that don't match; if none match, show the generic warning. Build the note text yourself from the parsed parts (the field, the index, the line numbers, a fixed wording per reliability).
3. Only mention indexes that exist in the request (`i < payments.len()`).
4. Suggested wording, one note per affected payment:
   - `unreliable_unverified`: `Payment 1: payee and amount were read by OCR only from document line(s) 12, 13. OCR can misread characters: check them against the document.`
   - `reliable_unverified`: `Payment 1: amount was read from document line 13, which OCR could not confirm. Check it against the document.`
   - generic: `Some values of this payment came from document lines that could not be verified. Check them before approving.`
5. Optional: if the payment has an attachment (`files[]`), the user can be pointed to it by name; 404 matches its sha256.

**Not required:** blocking or refusing anything because of 601/605; the pipeline already applied the user's safety level. If you later want a policy (for example, "a payment to an unsaved address from an `unreliable_unverified` line needs the policy password"), that is a separate decision, and 601 would be promoted to a named field per PIPELINE-OUTPUT rule 10.

## How to test

```sh
cd policy-engine && cargo test shared_examples          # pay-document.json must parse (it does today)
```

On a daemon with a wallet `savings` and reads on (e.g. `policy-engine/scripts/demo.sh`), submit `pipeline-outputs/valid/pay-document.json` with a fresh `requested_at`: the card should carry the notes above. A pipeline run that produces 405/601 for real: attach a scanned invoice (image or image-only PDF) and ask the pipeline to pay it; `uv run python -m flowtrace --socket <engine.sock> --doc <scan.png> "pay the invoice in \$doc1"` shows the exact meta it sends (stage 8, "Final payloads").

## Queries you can already run

```sql
-- payments whose values came from unverified document lines
SELECT r.run_id, r.requested_at, m.value AS reliability
FROM requests r JOIN request_meta m ON m.run_id = r.run_id AND m.meta_id = 601
WHERE m.value <> 'verified';
```
