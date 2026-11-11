# Schemas

Language-neutral contracts, JSON Schema draft 2020-12. Code in any language validates against these files; nothing here is generated from code.

| File | Who writes the data | Who checks it |
|---|---|---|
| `core/manifest.schema.json` | developers (each `manifest.json` under `pipeline/utilities/` and `pipeline/readers/`) | `pipeline/core/registry.py` at start-up |
| `core/route.llm.json` | router model (P-LLM call 1) | `pipeline/core/models.py` |
| `utilities/eth_transfer/args.llm.json` | planner model for `eth_transfer` | `pipeline/core/models.py` |
| `utilities/eth_transfer/args.schema.json` | the interpreter (merged call) | `pipeline/utilities/eth_transfer/handler.py` |
| `readers/document/payments.llm.json` | document reader model (Q-LLM) | `pipeline/core/models.py`, then `pipeline/readers/document/reader.py` |
| `doc/ocr_lines.schema.json` | `pipeline/ocr/adapter.py` (OCR message) | `pipeline/injection/detect.py`; mirrors `pipeline/core/doc_contract.py` |
| `doc/scan.schema.json` | `pipeline/injection/detect.py` (scan message) | `pipeline/readers/document/ingest.py`; mirrors `pipeline/core/doc_contract.py` |
| `engine/request.schema.json` | the pipeline | the pipeline before handing off; mirrors `docs/policy-engine/ARCHITECTURE.md#input-contract` |

Conventions:

- `*.llm.json` is what a model is asked to fill: flat, nullable fields, enums, no free text unless the field is shown to the user as a chat reply. Small models fill these reliably.
- `*.schema.json` is a strict check applied by code afterwards.
- Every object has `"additionalProperties": false` and lists all properties in `required` (OpenRouter strict structured-output rules).
- Rules JSON Schema can't express (EIP-55 checksums, "the value appears in the user's text", vague payee words) live in code next to the schema's user and are listed in that module's docstring.
