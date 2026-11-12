# Session context (2026-11-12)

Working notes for picking this work up again. Not a project doc: the team docs are under `docs/`.

## Project

EthereumFoundation: an AI-assisted wallet, testnets only (Sepolia, local anvil). Rules: `AGENTS.md`.

| Part | What |
|---|---|
| `pipeline/` | Python + LangGraph, run through `uv`. Natural-language request -> policy-engine payload. CaMeL design: router and planner (P-LLM) see only masked, trusted input; the reader (Q-LLM) reads untrusted documents and returns typed values; plain code checks everything; only `sinks/policy_engine.py` starts the engine. One utility: `eth_transfer`. |
| `policy-engine/` | Rust + Cedar: resolves names, enforces per-transaction and weekly caps, approval screen, sends with `cast`. |
| `contracts/`, `extension/`, `schemas/` | RecurringPayments + EIP-7702 delegate; WinSol Chrome extension + `winsol-bridge`; shared JSON Schemas. |

- Contract between pipeline and engine: `docs/PIPELINE-OUTPUT.md`.
- Pipeline docs: `docs/pipeline/{ARCHITECTURE,DECISIONS,ISSUES,INADEQUACIES}.md` (not humanized).
- Commits and PRs: follow `.agents/skills/` (humanizer on commit and PR text, no AI attribution, mergers rirzoo / ShashGreninja / Klaidoscope14).
- Tests: `uv run pytest` (offline). Conda env `ethirium` is also used to run the pipeline.

## Git state

- Local branch `master`; the repo's main branch is `main`; the only remote branch is `origin/f0101_base_pipeline`. Latest merge: PR #25 (`f0101_base_pipeline_ocr_injection`).
- Everything below is **uncommitted**. Before committing, move it to a properly nested branch (likely `f0101_base_pipeline_ocr_injection` or a child of it).

## Document path

```
file -> ocr/extract.py -> ocr/adapter.py (OCR message) -> injection/detect.py (scan message) -> ScanMessage.reader_text() -> reader (Q-LLM)
```

Messages are defined in `pipeline/core/doc_contract.py`, mirrored in `schemas/doc/ocr_lines.schema.json` and `schemas/doc/scan.schema.json`. Every line carries `tag`, `content`, `page`, `line` (global, increasing) and `origin` (`text` / `image`).

### What is stored in RAM

`Session.add_document_file` stores every line of every tag in `Document.scan_lines` (one entry per line). Withheld lines keep only their placeholder; the original text is not kept (the `OcrResult` holding it is dropped after ingest).

### What the Q-LLM sees (D31)

Every line, in order, with placeholders where text was withheld:

| Line | Tag in scan message | Content the Q-LLM sees |
|---|---|---|
| Verified | `verified` | the actual text |
| Unverified, from an image | `unverified` | the OCR text as read |
| Unverified, from the text layer | `unverified` | `ocr not detected` (real text discarded in `ocr/adapter.py`) |
| Flagged by the injection classifier | `injection` | `injection detected` (`INJECTED_CONTENT`) |
| White text found by OCR | `injection` | `white text` (`WHITE_TEXT_CONTENT`) |
| Flagged by the address rule or hidden tag characters | `injection` | `white text` |

- The Q-LLM gets the text in chunks: 1,500 characters, 200 overlap, at most 50 chunks (more -> `E_DOCUMENT`).
- Reader prompt rule 8 (`readers/document/prompts/system.txt`): placeholder lines hold no values.
- Reader values stay `Prov.UNTRUSTED`; the document is tainted when any line is unverified or flagged; `suspect_addresses` (rule hits) are dropped even on verified lines.
- If `reader` is in `PIPELINE_CLOUD_ROLES` with cloud allowed, the reader text (now including image OCR text) goes to OpenRouter, addresses tokenised.

### Injection detector (`injection/detect.py`)

- Per line: OCR `white_text` -> `injection`; Unicode tag characters -> `injection`; extractor rule (address near an override cue) -> `injection` + address into `suspect_addresses`.
- Classifier (`Horizon-Labs/prompt-injection-guard-base`, pinned, threshold 0.3, addresses masked) checks **all** lines in even blocks of up to 40. Placeholder strings (`white text`, `ocr not detected`) are included in the block text.
- Flagged block (score >= 0.3): `_attribute` slides 8-line windows (stride 4), takes the highest-scoring one, removes lines one at a time (max 8 per round) until the window drops below 0.3, then re-scores the block; up to 4 rounds. Found -> only those lines become `injection`; not found -> the whole block becomes `injection`. Other blocks are unaffected.
- No document-level score anymore (D27). Blocked (`E_DOCUMENT_BLOCKED`) only on OCR failure, unsupported type, classifier failure or missing model, or no verified text and no image OCR text.

## Changes made (all uncommitted)

Earlier in the working tree (before this session): D27 removed `injection/score.py` and document scoring; D28 page/origin on lines, classifier on all lines; D29 image-only documents kept; default local model `qwen3:8b`.

This session:

| File | Change |
|---|---|
| `pipeline/core/doc_contract.py` | `INJECTED_CONTENT = "injection detected"`; `injection` lines may carry `injection detected` or `white text`; macros are tuples of allowed strings; new `ScanMessage.reader_text()` returns every line |
| `pipeline/injection/detect.py` | classifier hit -> `injection detected`; rule / tag-character-only hits -> `white text` |
| `schemas/doc/scan.schema.json` | `injection` content enum: `injection detected`, `white text` |
| `pipeline/readers/document/ingest.py` | `FileReading.text = reader_text()`; blocked only with no verified text and no image OCR text |
| `pipeline/readers/document/reader.py` | taint flag text: `[this document has hidden characters, flagged or unverified lines: check the values]` |
| `pipeline/readers/document/prompts/system.txt` | rule 8 about placeholder lines |
| `pipeline/tests/ingest/test_contract.py`, `test_detect.py`, `test_files.py` | tests for `reader_text`, placeholders, renamed tests for the new behaviour |
| `docs/pipeline/` | ARCHITECTURE updated; DECISIONS D30 (nothing detected -> all text lines) and D31 (always every line, placeholders in place; supersedes D30's fallback); INADEQUACIES 15 rewritten |

## Test status

`uv run pytest`: 254 passed, 13 skipped, 1 failed.

- `pipeline/tests/ingest/test_detect.py::test_tag_characters_flag_a_line_without_the_model` fails because of the earlier D28 change: lines with tag characters are still sent to the classifier, so a missing model fails the whole scan. Fix option: skip lines already hit by tag characters (and placeholder lines) in the classifier step.

## Open items

- Placeholder lines are fed to the classifier and can be picked as culprits; consider filtering them out.
- The `white_text` distinction is lost in the scan record (stored as `injection` + `white text`, same as rule / tag-character hits).
- Unverified text-layer lines never reach the Q-LLM with real text; changing that needs `ocr/adapter.py` and the `doc_contract` rule.
- INADEQUACIES 19 and 20 still describe the removed combined score.
- ISSUES: I17 (engine wants the `pay` intent and spool handoff), I18 (single-name payee lookup), I20 (agreed doc schema), I22 (isolate OCR in a worker), I23 (no HTML handler), I24 (fixtures for the 29-file sweep).
- Not yet read: `pipeline/fixes.md`, `pipeline/vulnerabilities_to_fix.md`.
