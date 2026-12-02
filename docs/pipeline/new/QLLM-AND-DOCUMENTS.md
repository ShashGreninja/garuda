# Documents and the Q-LLM

## Attaching and preparing

`/attach <path>` (or Ctrl+O) in the wallet copies the file into the session dir and sends `attach` (PIPELINE-STDIO); the pipeline prepares it right away, in its own process: extraction into tagged lines, the injection classifier on every line, the safety decision (risk score S and the level's band). The report is shown, a question asked or the document blocked **at that moment**, before any model sees anything. What is kept as `$docN` is the readable lines only, each with its line number and tag. The P-LLM learns only the handle and the extension. Supported: pdf, docx, xlsx, png, jpg/jpeg, tif/tiff, webp, txt, md, csv, tsv.

Everything about tags, S, levels and the report: [DOCUMENT-SAFETY.md](DOCUMENT-SAFETY.md).

## Inside the interpreter (`parse_document`)

`parse_document("$doc1")` builds a `DocRef` from the prepared JSON (`readers/document/prepare.py` `docref`): the readable text, the line list, the suspect addresses, the level and S. It never reads the file again.

## The Q-LLM (`qllm/extractor.py`)

| | |
|---|---|
| Input | the readable lines of one document (with their numbers and tags), the `SchemaSpec` the P-LLM declared |
| Chunks | `chunk_lines`: whole lines, ~6000 chars, ~400 overlap, cut before a heading or after a table, a continued table's header repeated; ≤ 200 000 chars (D46). Local Q-LLM context `QLLM_NUM_CTX` (16384) |
| Per chunk | one `qllm` call: `qllm/prompts/system.txt`, the field list (types, enum values, descriptions), the chunk inside a random `<document-…>` tag |
| Reply | `{"records": [{field: value or null}]}` (JSON Schema from `schema_types.llm_schema`, every field nullable) |
| Checks | `schema_types.coerce` per field (grounding for address, amounts, numbers); suspect addresses dropped |
| Merge | partial records kept per chunk; joined after the last chunk when they agree and share an address or name (or one adds nothing); a single-record schema combines parts that don't disagree; `required` checked after the merge; none left → `E_DOCUMENT` with code-written reasons (`merge_records`) |
| Source lines | each accepted value is traced to the readable line(s) it appears on (`source_lines`); the value carries those numbers and the worst reliability of their tags into the request (meta 405/601) |
| Cloud | `CloudMasker(mask_addresses=True)`: document addresses become `<CADDR_n>` before OpenRouter, mapped back after |

The Q-LLM never sees the user's request, names, memory, other chunks or the P-LLM's script. The P-LLM's schema `description` strings do reach it; they come from the trusted planner.

## How values reach a request

`qllm_extract` returns `untrusted` values, each with its source lines and reliability. The interpreter forbids branching on them. The gate (GATE.md) refuses them in `never` fields and asks the user to confirm them in `confirm` fields, with the document name and taint note. The engine then shows its own approval card built from resolved data. A `pay` that used a document carries the file as an attachment (≤ 600 KB) and meta `404` (sha256), `405` (source lines), `600` (R), `601` (reliability), `604` (level) and `605` (S).
