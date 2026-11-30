---
name: adding-a-utility
description: How to add a new capability to the EthereumFoundation pipeline (an intent, an interpreter tool or a reader), e.g. a new engine intent, balance lookup, ERC-20, web browsing, a new document type. Use whenever a task asks the assistant to do something new, read a new kind of untrusted content, or cause a new kind of side effect. Covers the catalog, the intent models, interpreter tools, provenance, the release gate's field rules, security invariants, tests and docs that every new capability needs.
---

# Adding a capability to the pipeline

> **Status.** Matches branch `f010102_pllm_interpreter` (2026-11-13). Read `docs/pipeline/new/README.md` first. Where this file and the code disagree, the code wins; fix this file in the same change.

## 1. The model in one paragraph

The pipeline is CaMeL-style. The **P-LLM** (`pipeline/pllm/`) is called once per user message and sees only trusted input: masked text, wallet/payee/tag names from the engine's `query context`, document *handles*, and the **catalog** (`pipeline/catalog/spec.py`). It answers in chat or writes a **program** (a small Python subset) plus **schemas** for document reads. The **interpreter** (`pipeline/interpreter/`, a separate process) runs the program with our own AST evaluator: tools parse documents (OCR → injection scan) and call the **Q-LLM** (`pipeline/qllm/`) to fill a schema; **intent calls** queue engine requests and are validated at their line. Every value carries provenance (`literal`, `config`, `tool`, `untrusted`). The **release gate** (`pipeline/gate/release.py`) enforces per-field trust rules, asks the user to confirm document values, unmasks and builds the final payloads; the **engine layer** sends them to the policy-engine daemon socket. No model decides control flow on untrusted data, and no model output answers an engine prompt.

## 2. Decide what you are adding

| You need to... | Add | Example |
|---|---|---|
| let the user ask the engine for something new | an **intent** (needs the engine contract first) | a new `PIPELINE-OUTPUT.md` row |
| compute or fetch something inside a program | an interpreter **tool** | `today()`, a code-side comparison |
| read a new kind of untrusted content | a **reader** + a tool that returns a `DocRef` | `web`, `paste` (readers/web/, readers/paste/) |
| let documents carry a new kind of value | a schema **field type** | a token amount |

Prefer the smallest. A tool that reaches the network or the filesystem is the most sensitive change; get the user's agreement first.

## 3. Adding an intent

1. The intent's row in `docs/PIPELINE-OUTPUT.md` section 3 is agreed with the engine owners first, with examples in `pipeline-outputs/valid/` and `invalid/`. Pipeline work never edits `policy-engine/`.
2. `pipeline/catalog/intents.py`: a pydantic model (`_Envelope` subclass, `extra="forbid"`, rules mirroring the engine's parser, errors that never echo values); add it to `PipelineOutput` and `MODELS`.
3. `pipeline/catalog/spec.py`: an `IntentSpec` with every field's `kind` (`payer`, `payee`, `amount`, `typed`, `free`) and `untrusted` policy (`never`, `confirm`, `free`), `payer=True` if it takes a wallet, and an example call. Default to `never`.
4. `uv run python -m pipeline.catalog.export` (commit `pipeline-outputs/schema/`).
5. Tests: contract (`tests/catalog/`), gate rules (`tests/gate/`), a whole turn (`tests/flows/`), the real daemon parses it (`tests/engine/test_real_engine.py` picks up the new valid example automatically).

## 4. Adding a tool

1. `ToolSpec` in `spec.py` (signature, return, doc; `available=False` keeps it visible but refused).
2. `_tool_<name>(self, args, kwargs, line)` in `interpreter/runtime.py`. Return `Tracked` values with honest provenance: anything read from outside the process is `UNTRUSTED` with a `source` the user recognises. Raise `ScriptError` with code-written messages.
3. Anything the tool needs from the parent goes into the job (`interpreter/job.py`) explicitly; the child never gets the vault, the conversation or the engine socket.
4. Tests in `tests/interpreter/`.

## 5. Adding a reader

Follow `readers/document/`, `readers/web/` or `readers/paste/`: produce tagged lines in the document message shape (`core/doc_contract.py`), pass them to `readers/document/prepare.prepare_message` (injection classifier, the same safety decision), fail closed, keep the prepared JSON under a handle in `Session`, then return a `DocRef` from a tool. The Q-LLM then reads it with a P-LLM schema. `docs/pipeline/new/WEB.md` and `PASTE.md` describe the two newest readers.

## 6. Security invariants: never break these

1. Models never see secrets or user-typed addresses (`<ADDR_n>` tokens only). The P-LLM never sees document content, file names or results.
2. The program language stays a parsed subset run by our evaluator. Never `exec`, `eval` or import model text.
3. No branching, filtering or indexing on untrusted values.
4. Every untrusted value is `never` unless a field explicitly allows `confirm`; nothing from a document may reach `directory`, `settings`, `preferences`, `mandate`, `deposit`, `tx_control`, payer, hashes or URLs (pipeline D65).
5. Every P-LLM literal in a `payer`/`payee`/`amount`/`typed` field is grounded by the gate.
6. Effects happen only through the engine daemon; its prompts are answered by the user only, and read results never go back to a model.
7. A failure stops the program with a typed error and a template; later requests don't run.
8. Testnets only. Never pass `--private-key`; never log, store or commit keys. A schema or Cedar evaluation error is a denial: never loosen one to make a test pass.

The repo-wide safety rules in `AGENTS.md` still apply.

## 7. Tests every capability needs

| Kind | Must cover |
|---|---|
| Legitimate | a whole turn through `orchestrator/graph.py` with `ScriptedGateway` and the fake daemon |
| Shape | invalid arguments stop the program at their line |
| Grounding | a value the P-LLM invents is refused by the gate |
| Tampering | unknown tools, extra arguments, dunder access, too many requests |
| Malicious content | a document value in a `never` field is blocked; branching on it is refused; an injected file is blocked |
| Privacy | cloud input holds no address, secret or file name |
| Live | a case in `tests/live/` (Ollama if running, else OpenRouter) |

Tag each test with its tier, block and any regression id, and regenerate the index, as the `testing` skill says. Run with `uv run pytest`. Add deps with `uv add`, then re-export with the exact command in `pipeline/requirements.txt`'s header: `uv export --frozen --no-dev --extra cpu --format requirements-txt --no-hashes --emit-index-url --output-file pipeline/requirements.txt` (without `--extra cpu` and the index URLs, torch drops out of the file).

## 8. Docs and process

- `docs/pipeline/new/` (CATALOG, GATE, INTERPRETER as relevant) and the summary in `docs/pipeline/ARCHITECTURE.md`.
- `docs/pipeline/DECISIONS.md`: why it is built this way (provenance, untrusted policy).
- `docs/pipeline/INADEQUACIES.md`: what it does *not* protect against.
- An engine change becomes a row in `docs/pipeline/ISSUES.md` (owner: engine owners); `types.rs`, `lib.rs` and `main.rs` are shared files.
- Follow `updating-docs`, `commit-and-push` and `create-pr`.
