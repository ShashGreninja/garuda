# Pipeline: Architecture

The pipeline turns a natural-language request into policy-engine requests (any intent in [docs/PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) section 3) and hands them to its front end, the `wallet` TUI or the browser extension's native host `wallet-host` (D81), which runs it as a sandboxed child process ([docs/PIPELINE-STDIO.md](../PIPELINE-STDIO.md), D55, D59) and sends them to the engine daemon over its socket ([docs/ENGINE-SOCKET.md](../ENGINE-SOCKET.md)). Since branch `f010102_pllm_interpreter` (D29-D35) it works as:

```
user text → ingest (secret rejection, address masking) → P-LLM: chat reply | program + schemas (one static-check retry)
          → interpreter process (documents: OCR → injection scan → Q-LLM with the P-LLM's schema)
          → release gate (trust rules, user confirmations, unmasking, envelope, final check)
          → reply to the front end → policy engine daemon (card, passwords, caps, Cedar, sending)
```

It follows CaMeL: the privileged P-LLM sees only trusted, masked input and decides what to do; the quarantined Q-LLM reads untrusted documents and returns typed values; plain code checks everything and is the only thing that causes effects. **The detailed description is [new/](new/README.md)**: architecture, P-LLM, interpreter, catalog, documents and Q-LLM, gate, engine layer, security, testing, the web placeholder and the change list. This file is the summary.

The catalog includes the Ephemery `activity` read and the `history.direction` filter. Their wallet and counterparty fields use the same grounding rules as other reads (D72).

Rate asset symbols are grounded in user messages. The gate also checks named USDC/USDT assets and explicitly typed base amounts for rate requests. Conversation memory records the released rate pair and amount, not the engine's result. A program rejected by the interpreter's static checker gets one planner retry before interpretation (D135).

For an explicit payment to all saved payees, the pipeline builds the recipient list from the engine directory and passes the complete payment to the release gate. A request that names both a previous payment and the current directory asks the user which recipients they meant (D137). For an explicitly shared amount or asset in a named-payee batch, the planner can expand a singleton before interpretation (D136).

Payment replay uses the wallet history on the active testnet. It shows all rows for the requested payment in the order they were recorded, including their original statuses. The user confirms those rows before the pipeline constructs a new `pay` request. The planner receives no history rows (D138).

The planner receives a code-written summary of rate and payment asset support. When wallet result notes match the released requests in order, the pipeline pairs rate symbols with coarse outcome codes for follow-ups; quote values and engine messages stay out of model context (D76).

The terminal wallet sends `clear` to drop the graph's conversation memory, earlier grounding text, result notes, and inline sources. Explicit attachments survive that command. `detach` removes their handles, and new attachments get fresh handles (D134).

## Docs in this folder

| File | What |
|---|---|
| `ARCHITECTURE.md` | Current state, summary (this file) |
| `new/` | Detailed docs of the P-LLM / interpreter architecture |
| `DECISIONS.md` | Append-only decision log |
| `ISSUES.md` | Open items with owners |
| `INADEQUACIES.md` | Known limits and what would fix them |

Guide for adding an intent or tool: `.agents/skills/adding-a-utility/SKILL.md`.

## Run and test

| Task | Command |
|---|---|
| Whole system on anvil | `policy-engine/scripts/demo.sh` (daemon, `wallet` TUI, this pipeline as its child; [new/RUN-E2E.md](new/RUN-E2E.md)) |
| Chat | the `wallet` TUI, or the browser extension through `wallet-host` ([../policy-engine/EXTENSION-CAMEL.md](../policy-engine/EXTENSION-CAMEL.md), D81). Both start `python -I -m pipeline.serve` ([../PIPELINE-STDIO.md](../PIPELINE-STDIO.md), D55). The TUI has `/attach <file>` and `/filter <mode>`. The extension has an attach button and a Document filtering selector. |
| Offline tests | `uv run pytest` (scripted models, fake wallet relay, the real daemon if built); test types, tags and every suite: [../TESTING.md](../TESTING.md) |
| Live tests | `PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live` (Ollama if running, else OpenRouter with the key in `pipeline/.env`) |
| Regenerate intent schemas | `uv run python -m pipeline.catalog.export` |
| Add a dependency | `uv add <pkg>` (`uv.lock` is the only lock file, D120) |

Never call `python` directly. Python 3.14, uv project with `package = true` (so `python -I -m pipeline.serve` imports the installed package). Configuration: [new/ARCHITECTURE.md](new/ARCHITECTURE.md#configuration-pipelineenv-or-environment).

**Assets (D110, D111, D112).** A payment or a payment request can be in ETH or, where `query context` lists them, USDC or USDT (policy engine D187, D188); a payee's caps are set in all three together. The planner writes `assets=["USDT"]` only when the user named the token, and the gate checks that the user typed it (field kind `asset`, `_ground_assets`); a dollar amount is the same number in the token the user named and is never converted to ETH.

## Layout

| Path | What |
|---|---|
| `pipeline/orchestrator/` | `session.py` (vault, documents, engine, UI; never checkpointed), `graph.py` (LangGraph: plan → interpret → release; returns the `Released`) |
| `pipeline/serve.py`, `pipeline/ui.py` | the stdio loop the front end talks to (PIPELINE-STDIO), and `RelayUI` (the five UI moments as `ui` lines) |
| `pipeline/pllm/` | the P-LLM call and its prompt |
| `pipeline/catalog/` | intent models (the engine contract), catalog spec, schema export |
| `pipeline/interpreter/` | program checker/evaluator, values and provenance, schema types, the child process |
| `pipeline/qllm/` | the Q-LLM extractor and its prompt |
| `pipeline/readers/document/` | attach-time preparation: `prepare.py` (extract, classify, decide), `decide.py` (risk score, levels), `sanitize.py` |
| `pipeline/readers/web/` | web pages: find addresses, fetch, browser check, lines (the reader child), then the web model's verdict and the document decision in the session (WEB.md, D41-D44, D106) |
| `pipeline/readers/paste/` | pasted text (the wallet marks pastes as `paste` segments): lines (the reader child), then the web model's verdict and the document decision in the session (PASTE.md, D45, D106) |
| `pipeline/orchestrator/intake.py` | splits a message into typed text, `$pasteN` and `$webN` |
| `pipeline/ocr/`, `pipeline/injection/` | extractor and injection classifier, copied from `f010102_ocr_injection` and adapted (D36); the document model runs on onnxruntime since D117, so the wallet's install has no PyTorch (D120; it was CPU by default or CUDA opt-in, D68). Also the web and paste model (D95-D107): `web_model.py` (int8 ONNX, onnxruntime, no PyTorch), `web_worker.py` (one long-lived child the session keeps), `web_download.py` (pinned revision and SHA-256, private repository: a Hugging Face token, D108), `chunker.py` (the chunks it was trained on) |
| `pipeline/gate/` | the release gate |
| `pipeline/core/telemetry.py` | spans and metrics as `OT` lines on stderr, relayed by the front end (D114, [../OBSERVABILITY.md](../OBSERVABILITY.md)); off unless `EF_OTEL=1` |
| `pipeline/engine/` | `RelayEngine` (engine reads as `query` lines the front end relays), `context.py`; no socket |
| `pipeline/core/` | config (per-role primary/fallback, D58), model gateway (local roles use Ollama, and remote roles use the role-tagged wallet socket in Maximum privacy, D127), errors, progress, schemas, security, `nodump.py` |
| `schemas/` | `pllm/output.llm.json`, `doc/document.schema.json` |
| `pipeline-outputs/` | shared examples (from policy-engine-daemon-intents) and the generated `schema/` |

## Progress events (`core/progress.py`)

As D28, with the phases `understanding` (the P-LLM call), `running` (the interpreter process) and `reading_document` (Q-LLM calls; visible only when the interpreter runs in-process) plus the hidden `engine` marker while the engine holds the terminal.

## Tests

| Suite | Result |
|---|---|
| Offline (`uv run pytest`), 2026-11-16, `MVP` | 461 passed, 20 skipped |
| Sepolia through the wallet, 2026-11-16 | one payment planned by the pipeline (OpenRouter), sent in block 12145580 |
| Offline (`uv run pytest`), 2026-11-14 | 272 passed, 8 skipped (live) |
| Real engine daemon (debug build) | every `pipeline-outputs/valid` example accepted by its parser |
| Live, OpenRouter `openrouter/free` | 8 passed, twice |

Details: [new/TESTING.md](new/TESTING.md).

## Document path (attach time: `readers/document/prepare.py`)

```
attach <file> ─► ocr/extract.py read_document ─► injection/doc_model.py DocModel.verdict  ─► readers/document/decide.py
                 tagged lines (verified, unverified,   every line scored; flagged -> injection;     variables, risk score S,
                 ocr_only, white_text)                 chunk scores, M, W                          band: proceed/report/ask/block
             ─► report shown, question asked (band ask), blocked (band block) ─► $docN = readable lines only
```

- Runs in its own short process (`python -m pipeline.readers.document`) when the file is attached, before any model sees anything. The interpreter later gets only the prepared readable lines.
- Readable: `verified`, `unverified` (labelled `reliable_unverified`), `ocr_only` (`unreliable_unverified`), and `white_text` at safety level easy. `injection` lines never. Addresses on withheld lines are refused everywhere.
- The front ends map Regular, Enhanced and Maximum to the pipeline's safety levels `easy`, `medium` (default) and `hard`. The child reads `config.safety` or a PIPELINE-STDIO `safety` message. Tests can set `PIPELINE_INJECTION_LEVEL`.
- Meta 405 (source lines + reliability), 600, 601, 604, 605 (PIPELINE-OUTPUT 9.1).
- Code copied from branch `f010102_ocr_injection` and adapted (D36). The document model (D117: v3.3's encoder fine-tuned with the web model's recipe, INJECTION and PAYMENT_CHANGE outputs with a chunk head and a per-line head each, int8 ONNX; a line either output marks is flagged as an injection line; one line threshold per safety level, D140) replaced v3.3 (`goohhhhhhh/649`); it uses `web_model.py`'s line arithmetic and is downloaded once with `uv run python -m pipeline.injection.download` (three files with SHA-256 pins) into the git-ignored `pipeline/injection/models/injection_classifier/` (or `$INJECTION_MODEL_DIR`); the repository is private, so it needs a Hugging Face token from `$HF_TOKEN_DOCS` (else `$HF_TOKEN`) or typed when asked (D108, `injection/hf_token.py`). System tools: tesseract 5.x. docx and xlsx are not supported (D143).
- Full rules, the formula and the table: [new/DOCUMENT-SAFETY.md](new/DOCUMENT-SAFETY.md).
- Web pages and pastes use the same decision with a different classifier (D106): their reader child returns the lines, the session asks the web model's worker for the verdict and runs `finish_web` / `finish_paste`. The model is downloaded once with `uv run python -m pipeline.injection.web_download` into `pipeline/injection/models/web_classifier/` (or `$WEB_INJECTION_MODEL_DIR`); the repository is private, so it needs a Hugging Face token from `$HF_TOKEN_WEB` (else `$HF_TOKEN`) or typed when asked (D108). Without the model every page and paste is blocked.

## Remote planner requests

Remote planner calls to Groq request at most 2048 output tokens to reduce their
token budget. A request can still exceed the provider's limit when its prompt or
conversation is large, and a longer answer can be truncated. On HTTP 413 the
remote planner retries once without the worked examples: the system prompt's
EXAMPLES and each intent's `e.g.` line go, every field description stays (D74). The retry keeps the planner rules, wallet context, conversation,
current message and output schema. If it fails, normal fallback handling applies.

