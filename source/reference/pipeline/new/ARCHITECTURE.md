# Architecture

## In one paragraph

A user message is checked and masked in code, then sent to **one** model call, the **P-LLM**. The P-LLM either answers in chat (and the turn ends) or writes a short **program** plus the **schemas** its document reads need. The P-LLM is not called again for that message. The program runs in a **separate interpreter process**. There it may parse attached documents (OCR, then the prompt-injection scan) and ask the quarantined **Q-LLM** to fill a schema from the verified lines. Each intent call in the program queues one request for the policy engine and is validated at its line. The interpreter returns JSON only. Plain code (the **release gate**) applies the trust rules, asks the user to confirm document-derived values, swaps masked addresses back and builds the final [PIPELINE-OUTPUT](../../PIPELINE-OUTPUT.md) payloads. The payloads return in one `reply` to the terminal wallet or Chrome's `wallet-host` ([PIPELINE-STDIO](../../PIPELINE-STDIO.md)). Both start the sandboxed pipeline child (`python -I -m pipeline.serve`) and submit released requests over the daemon's [engine socket](../../ENGINE-SOCKET.md). The engine resolves names, checks caps and Cedar policy, builds the approval card, and signs.

This follows CaMeL: the privileged model sees only trusted, masked input and decides *what* to do; the quarantined model reads untrusted content and can only return typed values; code checks every value and is the only thing that causes effects.

## Flow of one message

```
wallet: turn{segments, hint}  (serve.py: one line per message, stdin/stdout)
  │  Session.ingest (orchestrator/session.py)
  │    length check · secret scan → reject (E_SENSITIVE_INPUT) · addresses → <ADDR_n> (vault)
  ▼
LangGraph turn (orchestrator/graph.py)
  plan ──────► P-LLM (pllm/planner.py), once
  │              sees: system prompt + catalog + CONTEXT (engine `query context`, names only, read
  │                    through the wallet; default wallet; doc handles + file type; SQL schema;
  │                    the wallet's hint) + masked conversation
  │              returns {"kind": "chat"|"program", "reply", "script", "schemas"}
  ├── chat ───► reply{chat}, END
  └── program
       interpret ─► interpreter process (python -m pipeline.interpreter; interpreter/job.py)
       │              job: script, schemas, document paths, default wallet, wallet names
       │              tools: parse_document → readers/document (OCR → injection scan → verified lines)
       │                     qllm_extract  → qllm/extractor.py (Q-LLM, schema from the P-LLM, grounding)
       │                     fetch_web("$webN") → the page checked when the message came in (WEB.md)
       │                     today()
       │              intents: pay(...), recurring(...), config(...), status(...), ... each validated
       │              result: requests with every value labelled (literal/config/tool/untrusted), picks, docs
       release ──► gate (gate/release.py)
                      picks · trust rules per field · grounding · user confirmations (ui lines) ·
                      <ADDR_n> → address · envelope (requested_at, meta) · final pydantic check
                      → Released → reply{request | steps | plan, attach} to the wallet, END
wallet: runs the reply on the engine (cards, passwords, done), then note{results} → next turn's memory
```

| Step | Module | Model? | Sees |
|---|---|---|---|
| Ingest | `orchestrator/session.py`, `core/security/` | no | raw text (stops here) |
| Plan | `pllm/planner.py` | P-LLM, once | masked text, names, handles |
| Interpret | `interpreter/` (child process) | Q-LLM per `qllm_extract` | program; document text only inside, only to the Q-LLM |
| Parse document | `readers/document/prepare.py` (in its own process) → `ocr/`, `injection/`, `readers/document/decide.py` | injection classifier (local) | the file |
| Release | `gate/release.py` | no | the interpreter's JSON, the vault |
| Hand back | `serve.py` | no | the `Released`; the wallet delivers it |

## Repository layout

```
pipeline/
  serve.py               the front end's child (the wallet or wallet-host): PIPELINE-STDIO loop, strict parsing, reply_of, non-dumpable
  ui.py                  UI protocol, RelayUI (ui lines to the wallet), ScriptedUI (tests)
  core/                  config (roles pllm/qllm, primary/fallback, Ollama probe), models (gateway), nodump, errors, progress,
                         schemas loader, jsonparse, paths, doc_contract, security/{secrets,vault,logging}
  catalog/
    intents.py           pydantic model per intent = the engine contract (PIPELINE-OUTPUT §4.1)
    spec.py              intents + tools + schema field types; per-field kind and untrusted policy
    export.py            writes pipeline-outputs/schema/<intent>.schema.json
  pllm/
    planner.py           Planner, PlannerContext, PllmOutput
    prompts/system.txt   the P-LLM prompt (behaviour: never humanized)
  interpreter/
    runtime.py           language checker + evaluator, tools, intent calls, limits
    values.py            Tracked / Record / RecordChoice / Pick / DocRef; wire format
    schema_types.py      P-LLM schema specs → Q-LLM JSON Schema + code validators
    job.py               job/result protocol; run_job (in-process), run_subprocess (child)
    __main__.py          child entry: stdin job → stdout result
  qllm/
    extractor.py         chunking (whole lines, table headers repeated), Q-LLM calls, grounding, merge of partial records (D46)
    prompts/system.txt
  readers/
    document/            prepare.py (OCR → injection scan → decision → secret scan + sanitise → DocRef), decide.py
                         (the safety table, DOCUMENT-SAFETY.md), sanitize.py, __main__.py (child-process entry)
    web/                 urls.py, fetch.py, browser.py (Playwright Chromium), page.py, normalize.py, prepare.py (WEB.md)
    paste/               terminal.py (bracketed paste, burst timing), prepare.py (PASTE.md)
  ocr/extract.py         text and lines from PDFs, images, text files
  injection/             classifier.py (prompt-injection scan), model_dir.py, download.py (fetches the pinned model)
  gate/release.py        the release gate
  engine/
    client.py            RelayEngine: engine reads as query lines the wallet relays; Done
    context.py           query context/schema → PlannerContext
  orchestrator/
    intake.py            splits a message into typed text, pastes and web pages, before any model
    session.py           Session (vault, documents, engine reads, UI, notes), make_session
    graph.py             LangGraph StateGraph: plan → interpret → release; run_turn returns the Released
  devtools/flowtrace/    the dev-only flow tracer (FLOWTRACE.md)
  tests/                 catalog, core, devtools, engine, flows, gate, ingest, interpreter, paste, qllm, serve, web, live, fixtures (reference/TESTING.md)
schemas/pllm/output.llm.json      the P-LLM's output schema
schemas/doc/*.schema.json         OCR and scan messages (unchanged)
pipeline-outputs/                 imported from policy-engine-daemon-intents; schema/ generated here
policy-engine/                    the engine, the daemon and the wallet (docs/policy-engine/)
```

## Libraries

| Need | Library |
|---|---|
| Turn orchestration, conversation memory | LangGraph `StateGraph`, `add_messages`, `InMemorySaver` |
| Model clients | LangChain `ChatOllama`, `ChatOpenAI` (OpenRouter base URL) |
| Memory trimming | LangChain `trim_messages` |
| Chunking documents for the Q-LLM | own `chunk_lines` (D46) |
| Web pages | httpx (fetch), Playwright Chromium (visibility check), BeautifulSoup + lxml (lines), tldextract (sites), confusable_homoglyphs |
| Payload and schema validation | pydantic v2 (intents, P-LLM output, schema specs), jsonschema (model replies) |
| Program parsing | Python `ast` (parse only; the evaluator is ours, nothing is executed) |
| Wallet transport | stdin/stdout JSON lines (PIPELINE-STDIO) |

## Models: per role, local or remote, with a chosen fallback

Roles are `pllm` and `qllm` (`core/config.py`). Each has a `primary`, an optional `fallback` and an `on_fail` policy (`auto`, `ask`, `off`), set by the user in the wallet (policy engine D111) and sent in `hello`/`config` (pipeline D58). A model is `local` (Ollama at `local.host`, loopback only) or `remote` (any OpenAI-compatible endpoint, OpenRouter by default; an `openrouter.ai` endpoint is always sent `provider.data_collection: deny`). The gateway (`core/models.py`) tries the primary, validates the first JSON object of the reply against the schema, makes one repair attempt, then applies `on_fail`; with no usable model it raises `E_MODEL_UNAVAILABLE`. Remote input is masked by `CloudMasker` (wallet and payee names → `<WALLET_n>`/`<PAYEE_n>`, emails/phones → `<PII_n>`, for the Q-LLM document addresses → `<CADDR_n>`) and the reply is mapped back. Detail: [MODELS.md](MODELS.md).

## Configuration (`pipeline/.env` or environment)

Under the wallet, model settings, the default wallet and the safety level come from `hello`/`config` ([PIPELINE-STDIO](../../PIPELINE-STDIO.md) section 5), and the wallet clears the environment. The variables below are only the dev and test seed (`Settings.from_env`), used when `config` is null.

| Variable | Default | Meaning |
|---|---|---|
| `PIPELINE_BACKENDS` | `cloud,local` | The first usable backend is the primary, the second the fallback (`on_fail` `auto`) |
| `PIPELINE_ALLOW_CLOUD` | `0` | Must be `1`, with `OPENROUTER_API_KEY`, for an OpenRouter model |
| `PIPELINE_CLOUD_ROLES` | `pllm` | Roles allowed on OpenRouter. The extractor uses Ollama by default. |
| `OPENROUTER_API_KEY` | none | Never logged or printed |
| `OPENROUTER_MODEL` / `OPENROUTER_MODEL_PLLM` / `OPENROUTER_MODEL_QLLM` | `openrouter/free` | Remote model, per role if set |
| `PLLM_MODEL` / `QLLM_MODEL` / `OLLAMA_HOST` | `qwen2.5:7b-instruct` / same as P-LLM / `http://127.0.0.1:11434` | Local models |
| `PIPELINE_LOCAL_TIMEOUT` / `PIPELINE_CLOUD_TIMEOUT` | `60` / `90` | Seconds per model call |
| `QLLM_NUM_CTX` | `16384` | Ollama context size for the Q-LLM |
| `PLLM_NUM_CTX` | `16384` | Ollama context size for the P-LLM; its system prompt and catalog alone are about 7100 tokens |
| `PIPELINE_DEFAULT_PAYER` | none | Wallet used when the user names none (else the only wallet) |
| `PIPELINE_INTERPRETER_TIMEOUT` | `600` | Seconds before the interpreter process is killed |
| `PIPELINE_INJECTION_LEVEL` | `medium` | Document safety level: `easy`, `medium` or `hard` |
| `PIPELINE_NETWORK` | `sepolia` | `sepolia` or `anvil`; the engine's own network setting is what counts |
| `PIPELINE_ALLOW_TRACING` | unset | `1` keeps LangSmith/LangChain tracing variables; otherwise importing `core/config.py` sets them to `false` and drops their API keys, so no prompt reaches a tracing service |
| `FLOWTRACE_FILE` | unset | With `FLOWTRACE=1`, write flow-trace events to this file instead of stderr (standalone runs and tests; FLOWTRACE.md) |

## Run

```sh
uv sync                                                     # installs `pipeline` into .venv (editable); no PyTorch (D120)
policy-engine/scripts/demo.sh                               # the wallet on anvil, with the pipeline as its child
.venv/bin/python -I -m pipeline.serve                       # the child by hand (JSON lines, RUN-E2E.md)
uv run python -m pipeline.catalog.export                    # regenerate pipeline-outputs/schema/
uv run pytest                                               # offline
PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live     # real models (Ollama or OpenRouter)
```

## Conversation memory

LangGraph state `messages` with `add_messages`, checkpointed by `InMemorySaver` (RAM only, per thread id). It holds the masked user messages and, for each turn, only the P-LLM's own reply plus `[handed to the wallet: <intents>]`, and the wallet's `note` as `[engine answered: <intent>: <code>]`. Read results, rows, transaction hashes and document values never enter it. Before each P-LLM call it is trimmed to the last `memory_messages` (12) messages with `trim_messages`.

The gate grounds literals against the masked user messages kept in `Session.user_texts` (the same window), so "pay alice" in one message and "0.5" in the next both count as typed.
