# Pipeline: Architecture

The pipeline turns a natural-language request into policy-engine requests (any intent in [docs/PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) section 3) and hands them to the `wallet`, which runs it as a sandboxed child process ([docs/PIPELINE-STDIO.md](../PIPELINE-STDIO.md), D55, D59) and sends them to the engine daemon over its socket ([docs/ENGINE-SOCKET.md](../ENGINE-SOCKET.md)). Since branch `f010102_pllm_interpreter` (D29-D35) it works as:

```
user text → ingest (secret rejection, address masking) → P-LLM: chat reply | program + schemas (one syntax retry)
          → interpreter process (documents: OCR → injection scan → Q-LLM with the P-LLM's schema)
          → release gate (trust rules, user confirmations, unmasking, envelope, final check)
          → reply to the wallet → policy engine daemon (card, passwords, caps, Cedar, sending)
```

It follows CaMeL: the privileged P-LLM sees only trusted, masked input and decides what to do; the quarantined Q-LLM reads untrusted documents and returns typed values; plain code checks everything and is the only thing that causes effects. **The detailed description is [new/](new/README.md)**: architecture, P-LLM, interpreter, catalog, documents and Q-LLM, gate, engine layer, security, testing, the web placeholder and the change list. This file is the summary.

The catalog includes the Ephemery `activity` read and the `history.direction` filter. Their wallet and counterparty fields use the same grounding rules as other reads (D68).

Rate asset symbols are grounded in user messages. The gate also checks named USDC/USDT assets and explicitly typed base amounts for rate requests. Conversation memory records the released rate pair and amount, not the engine's result. An invalid program syntax gets one planner retry before interpretation (D75).

The planner receives a code-written summary of rate and payment asset support. When wallet result notes match the released requests in order, the pipeline pairs rate symbols with coarse outcome codes for follow-ups; quote values and engine messages stay out of model context (D76).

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
| Chat | the `wallet` TUI only; it starts `python -I -m pipeline.serve` ([../PIPELINE-STDIO.md](../PIPELINE-STDIO.md), D55). `attach <file>` and `safety <level>` are wallet commands |
| Offline tests | `uv run pytest` (scripted models, fake wallet relay, the real daemon if built) |
| Live tests | `PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live` (Ollama if running, else OpenRouter with the key in `pipeline/.env`) |
| Regenerate intent schemas | `uv run python -m pipeline.catalog.export` |
| Add a dependency | `uv add <pkg>`, then `uv export --no-hashes --no-dev --format requirements-txt -o pipeline/requirements.txt` |

Never call `python` directly. Python 3.14, uv project with `package = true` (so `python -I -m pipeline.serve` imports the installed package). Configuration: [new/ARCHITECTURE.md](new/ARCHITECTURE.md#configuration-pipelineenv-or-environment).

## Layout

| Path | What |
|---|---|
| `pipeline/orchestrator/` | `session.py` (vault, documents, engine, UI; never checkpointed), `graph.py` (LangGraph: plan → interpret → release; returns the `Released`) |
| `pipeline/serve.py`, `pipeline/ui.py` | the stdio loop the wallet talks to (PIPELINE-STDIO), and `RelayUI` (the five UI moments as `ui` lines) |
| `pipeline/pllm/` | the P-LLM call and its prompt |
| `pipeline/catalog/` | intent models (the engine contract), catalog spec, schema export |
| `pipeline/interpreter/` | program checker/evaluator, values and provenance, schema types, the child process |
| `pipeline/qllm/` | the Q-LLM extractor and its prompt |
| `pipeline/readers/document/` | attach-time preparation: `prepare.py` (extract, classify, decide), `decide.py` (risk score, levels), `sanitize.py` |
| `pipeline/readers/web/` | web pages: find addresses, fetch, browser check, lines, then the document decision (WEB.md, D41-D44) |
| `pipeline/readers/paste/` | pasted text (the wallet marks pastes as `paste` segments): lines, then the document decision (PASTE.md, D45) |
| `pipeline/orchestrator/intake.py` | splits a message into typed text, `$pasteN` and `$webN` |
| `pipeline/ocr/`, `pipeline/injection/` | extractor and injection classifier, copied from `f010102_ocr_injection` and adapted (D36); PyTorch CPU by default or CUDA opt-in (D68) |
| `pipeline/gate/` | the release gate |
| `pipeline/engine/` | `RelayEngine` (engine reads as `query` lines the wallet relays), `context.py`; no socket |
| `pipeline/core/` | config (per-role primary/fallback, D58), model gateway (direct provider in normal mode; role-tagged UDS in zkAPI mode), errors, progress, schemas, security, `nodump.py` |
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
attach <file> ─► ocr/extract.py read_document ─► injection/classifier.py classify_lines ─► readers/document/decide.py
                 tagged lines (verified, unverified,   every line scored; flagged -> injection;     variables, risk score S,
                 ocr_only, white_text)                 chunk scores, M, W                          band: proceed/report/ask/block
             ─► report shown, question asked (band ask), blocked (band block) ─► $docN = readable lines only
```

- Runs in its own short process (`python -m pipeline.readers.document`) when the file is attached, before any model sees anything. The interpreter later gets only the prepared readable lines.
- Readable: `verified`, `unverified` (labelled `reliable_unverified`), `ocr_only` (`unreliable_unverified`), and `white_text` at safety level easy. `injection` lines never. Addresses on withheld lines are refused everywhere.
- Safety level easy / medium (default) / hard: the wallet's `safety <level>` command (PIPELINE-STDIO `safety`), `config.safety`, or `PIPELINE_INJECTION_LEVEL` in tests.
- Meta 405 (source lines + reliability), 600, 601, 604, 605 (PIPELINE-OUTPUT 9.1).
- Code copied from branch `f010102_ocr_injection` and adapted (D36). Model `icefireman/injection_classifier_eth`, downloaded once with `uv run python -m pipeline.injection.download` into the git-ignored `pipeline/injection/models/`. System tools: tesseract 5.x, LibreOffice.
- Full rules, the formula and the table: [new/DOCUMENT-SAFETY.md](new/DOCUMENT-SAFETY.md).

## Off-chain quote provider (`offchain/`, from f04_exchangeratefetch)

> **Superseded for the wallet (pipeline D66, policy engine D136):** the engine now answers the `rate` intent itself from Uniswap V3's QuoterV2, so the pipeline no longer needs this provider. It is kept until its owner removes it.

The off-chain quote provider fetches indicative ETH/USDC exchange rates from the Uniswap Trading API. It is a data source only: it does not build, sign or broadcast a transaction.

### Modules

| Path | Responsibility |
|---|---|
| `offchain/rates.py` | Validate quote inputs, call Uniswap, validate the response, and return `ExchangeRate` |
| `offchain/tests/test_rates.py` | Unit and boundary tests for the provider |
| `.env.example` | Documents the `UNISWAP_API_KEY` setup and quote command |

### Flow

1. A caller supplies an ETH amount, or accepts the `0.01` ETH default.
2. The provider converts the decimal amount to wei without floating-point arithmetic.
3. It sends an exact-input request for Sepolia ETH to USDC using the Uniswap Trading API.
4. The API response is checked for the expected routing type, chain, tokens, input amount and bounded integer output.
5. The provider converts the output from USDC base units and returns an immutable `ExchangeRate`.

The API requires a `swapper` field even for a quote. Quote-only callers do not provide a wallet; the provider uses an internal nonzero address solely to satisfy that API field.

### Contract

`fetch_exchange_rate()` returns:

- `amount_in`: ETH as `Decimal`
- `amount_out`: USDC as `Decimal`
- `rate`: USDC per ETH as `Decimal`
- `fetched_at`: UTC timestamp
- `base`, `quote`, `source` and `chain_id` metadata

`ExchangeRateError` is raised for invalid input, missing credentials, transport failures, API failures or untrusted response data.

### Limits

- The network is pinned to Sepolia (`11155111`).
- The endpoint is quote-only; no private key, keystore or signing path is used.
- Requests time out after 10 seconds and responses are limited to 1 MiB.
- The caller is responsible for deciding how long a returned rate remains useful.
## Remote planner requests

Remote planner calls to Groq request at most 2048 output tokens to reduce their
token budget. A request can still exceed the provider's limit when its prompt or
conversation is large, and a longer answer can be truncated. On HTTP 413 the
remote planner retries once without the worked examples: the system prompt's
EXAMPLES and each intent's `e.g.` line go, every field description stays (D74). The retry keeps the planner rules, wallet context, conversation,
current message and output schema. If it fails, normal fallback handling applies.

