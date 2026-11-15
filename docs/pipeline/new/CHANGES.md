# Changes compared with `f0101_base_pipeline`

## Imported unchanged from `policy-engine-daemon-intents`

`policy-engine/` (whole folder, replacing this branch's copy), `pipeline-outputs/valid/`, `pipeline-outputs/invalid/`, `docs/PIPELINE-OUTPUT.md`, `docs/ENGINE-SOCKET.md`, `docs/FEATURES.md`, `docs/policy-engine/`. None of them were edited.

## Added

| Path | What |
|---|---|
| `pipeline/catalog/` | `intents.py`, `spec.py`, `export.py` |
| `pipeline/pllm/` | `planner.py`, `prompts/system.txt` |
| `pipeline/interpreter/` | `runtime.py`, `values.py`, `schema_types.py`, `job.py`, `__main__.py` |
| `pipeline/qllm/` | `extractor.py`, `prompts/system.txt` |
| `pipeline/gate/release.py` | the release gate |
| `pipeline/engine/` | `client.py`, `context.py` |
| `pipeline/orchestrator/` | `session.py`, `graph.py` |
| `pipeline/ui.py` | UI protocol and implementations |
| `pipeline/readers/document/load.py` | file → `DocRef` |
| `pipeline/readers/web/` | placeholder |
| `schemas/pllm/output.llm.json` | P-LLM output schema |
| `pipeline-outputs/schema/` | generated JSON Schema per intent |
| tests | `catalog/`, `interpreter/`, `qllm/`, `gate/`, `engine/`, `flows/`, `live/test_live_models.py`, `fixtures/fake_daemon.py`, new `helpers.py` |
| `docs/pipeline/new/` | this folder |

## Changed

| Path | Change |
|---|---|
| `pipeline/__main__.py` | new CLI: `--doc`, `--socket`, `attach <file>` in chat |
| `pipeline/core/config.py` | roles `pllm`/`qllm`; `engine_socket`; `interpreter_timeout`; Ollama probe (`ollama_has`, `local_probe`); engine command settings removed |
| `pipeline/core/models.py` | docstring (roles) |
| `pipeline/core/errors.py` | new codes (`E_SCRIPT_*`, `E_INTERPRETER`, `E_UNGROUNDED`, `E_WEB_UNSUPPORTED`, `E_DOCUMENT_UNKNOWN`, `E_ENGINE_*`); engine-command codes removed |
| `pipeline/core/progress.py`, `cli_progress.py` | phases `understanding` (P-LLM), `running` (interpreter), `reading_document` (Q-LLM) |
| `pipeline/tests/core/*`, `tests/ingest/test_files.py` | new role names; loader and extractor in place of the old reader |
| `pipeline/.env` (local, untracked) | `PIPELINE_BACKENDS=local,cloud` (was `cloud`) |
| `pipeline/.env.example`, `pyproject.toml`, `schemas/README.md`, `.agents/skills/adding-a-utility/SKILL.md` | updated for the new design |

## Removed

| Path | Replaced by |
|---|---|
| `pipeline/graph/` (router/planner LangGraph, session) | `orchestrator/` |
| `pipeline/utilities/` (`eth_transfer`) | catalog intents + gate |
| `pipeline/sinks/policy_engine.py` (`policy-engine run <file>`) | `engine/client.py` (daemon socket) |
| `pipeline/prompts/router.txt` | `pllm/prompts/system.txt` |
| `pipeline/core/registry.py`, `core/flow_policy.py` | `catalog/spec.py`, `gate/release.py` |
| `pipeline/readers/base.py`, `readers/document/reader.py`, its manifest and prompt | `qllm/extractor.py`, `readers/document/load.py` |
| `schemas/core/`, `schemas/utilities/`, `schemas/readers/`, `schemas/engine/request.schema.json` | `schemas/pllm/`, `pipeline-outputs/schema/` |
| tests for the removed modules (`graph/`, `utilities/`, `sinks/`, `readers/`, `attacks/`, `live/test_live_openrouter.py`, `core/test_schemas_registry.py`, `fixtures/fake_engine.py`) | the new suites; attack cases moved to `interpreter/`, `gate/`, `flows/` |

The OCR (`pipeline/ocr/`) and injection (`pipeline/injection/`) layers and their tests are unchanged.

## 2026-11-14: document safety (D36-D40)

| Change | Where |
|---|---|
| Branch renamed `f010102_pllm_interpreter` → `f010103_pllm_interpreter` (`f010102` is the OCR branch on the remote) | git |
| Extractor, classifier, download, model folder, doc contract copied from `f010102_ocr_injection` and adapted | `pipeline/ocr/extract.py`, `pipeline/injection/{classifier,download,model_dir}.py`, `pipeline/core/doc_contract.py` |
| Removed | `pipeline/ocr/adapter.py`, `pipeline/injection/{detect,score,rules}.py`, `pipeline/readers/document/{ingest,load}.py`, `schemas/doc/{ocr_lines,scan}.schema.json`, the old ingest tests |
| Added | `pipeline/readers/document/{decide,prepare,__main__}.py`, `pipeline/orchestrator/commands.py`, `schemas/doc/document.schema.json`, `pipeline/tests/ingest/test_documents.py`, `docs/pipeline/new/DOCUMENT-SAFETY.md` |
| Changed | `Session.attach` (prepare, report, ask), `interpreter/job.py` (prepared documents), `qllm/extractor.py` (source lines), `interpreter/values.py` (lines, reliability on values), `gate/release.py` (meta 405/601/604/605, line in confirmations), `core/config.py` (`PIPELINE_INJECTION_LEVEL`), CLI `--safety` and `safety` command |
| Contract | `docs/PIPELINE-OUTPUT.md` meta rows 405, 601, 604, 605 and section 9.1; `docs/policy-engine/DECISIONS.md` D108, `ISSUES.md` I41 |
