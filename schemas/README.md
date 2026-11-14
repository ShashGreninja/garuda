# Schemas

Language-neutral contracts, JSON Schema draft 2020-12, for what models are asked to fill and for the pipeline's internal document messages. The engine contract's JSON Schemas are generated from the pydantic models into `pipeline-outputs/schema/` (`uv run python -m pipeline.catalog.export`), not kept here.

| File | Who writes the data | Who checks it |
|---|---|---|
| `pllm/output.llm.json` | the P-LLM (one call per message) | `pipeline/core/models.py`, then `pipeline/pllm/planner.py` (`PllmOutput`) |
| `doc/document.schema.json` | `pipeline/ocr/extract.py` `read_document` (the document message: tagged lines) | `pipeline/readers/document/prepare.py`; generated from `pipeline/core/doc_contract.py` `DocMessage` (a test keeps them in step) |

The Q-LLM's schema is built per program from the P-LLM's schema spec (`pipeline/interpreter/schema_types.py`, `llm_schema`).

Conventions:

- `*.llm.json` is what a model is asked to fill: flat, nullable fields, enums, no free text unless the field is shown to the user as a chat reply or is a program checked by the interpreter.
- `*.schema.json` is a strict check applied by code.
- Every object has `"additionalProperties": false` and lists all properties in `required` (OpenRouter strict structured-output rules).
- Rules JSON Schema can't express (EIP-55 checksums, "the value appears in the user's text", grounding in a document chunk) live in code next to the schema's user and are listed in that module's docstring.
