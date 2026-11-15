# Architecture

## In one paragraph

A user message is checked and masked in code, then sent to **one** model call, the **P-LLM**. The P-LLM either answers in chat (and the turn ends) or writes a short **program** plus the **schemas** its document reads need. The P-LLM is not called again for that message. The program runs in a **separate interpreter process**. There it may parse attached documents (OCR, then the prompt-injection scan) and ask the quarantined **Q-LLM** to fill a schema from the verified lines. Each intent call in the program queues one request for the policy engine and is validated at its line. The interpreter returns JSON only. Plain code (the **release gate**) applies the trust rules, asks the user to confirm document-derived values, swaps masked addresses back and builds the final [PIPELINE-OUTPUT](../../PIPELINE-OUTPUT.md) payloads. The **engine layer** sends them over the daemon socket ([ENGINE-SOCKET](../../ENGINE-SOCKET.md)), and the engine takes it from there: name resolution, caps, Cedar, the approval card, signing.

This follows CaMeL: the privileged model sees only trusted, masked input and decides *what* to do; the quarantined model reads untrusted content and can only return typed values; code checks every value and is the only thing that causes effects.

## Flow of one message

```
user text
  │  Session.ingest (orchestrator/session.py)
  │    length check · secret scan → reject (E_SENSITIVE_INPUT) · addresses → <ADDR_n> (vault)
  ▼
LangGraph turn (orchestrator/graph.py)
  plan ──────► P-LLM (pllm/planner.py), once
  │              sees: system prompt + catalog + CONTEXT (engine `query context`, names only;
  │                    default wallet; doc handles + file type; SQL schema) + masked conversation
  │              returns {"kind": "chat"|"program", "reply", "script", "schemas"}
  ├── chat ───► reply shown, END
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
       │              picks · trust rules per field · grounding · user confirmations ·
       │              <ADDR_n> → address · envelope (requested_at, meta) · final pydantic check
       deliver ──► engine layer (engine/client.py, engine/context.py)
                      one submit / several submits (parts) / one sequence
                      engine prompts (card, passwords, confirms) answered by the user only
                      done → shown to the user; memory keeps intents and codes only
```

| Step | Module | Model? | Sees |
|---|---|---|---|
| Ingest | `orchestrator/session.py`, `core/security/` | no | raw text (stops here) |
| Plan | `pllm/planner.py` | P-LLM, once | masked text, names, handles |
| Interpret | `interpreter/` (child process) | Q-LLM per `qllm_extract` | program; document text only inside, only to the Q-LLM |
| Parse document | `readers/document/load.py` → `ingest.py` → `ocr/`, `injection/` | injection classifier (local) | the file |
| Release | `gate/release.py` | no | the interpreter's JSON, the vault |
| Deliver | `engine/` | no | final payloads; prompts from the engine |

## Repository layout

```
pipeline/
  __main__.py            CLI (uv run python -m pipeline)
  cli_progress.py        spinner + phase timings (stderr)
  ui.py                  UI protocol, TerminalUI, ScriptedUI (tests)
  core/                  config (roles pllm/qllm, Ollama probe), models (gateway), errors, progress,
                         schemas loader, jsonparse, provenance, doc_contract, security/{secrets,vault,logging}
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
    document/            ingest.py (OCR → injection scan), load.py (→ DocRef), sanitize.py
    web/                 urls.py, fetch.py, browser.py (Playwright Chromium), page.py, normalize.py, prepare.py (WEB.md)
    paste/               terminal.py (bracketed paste, burst timing), prepare.py (PASTE.md)
  ocr/  injection/       unchanged from f0101_base_pipeline
  gate/release.py        the release gate
  engine/
    client.py            socket client, prompt handling, card rendering
    context.py           query context/schema → PlannerContext; deliver() released requests
  orchestrator/
    session.py           Session (vault, documents, engine, UI), make_session
    graph.py             LangGraph StateGraph: plan → interpret → release → deliver
  tests/                 catalog, core, engine, flows, gate, ingest, interpreter, qllm, live, fixtures
schemas/pllm/output.llm.json      the P-LLM's output schema
schemas/doc/*.schema.json         OCR and scan messages (unchanged)
pipeline-outputs/                 imported from policy-engine-daemon-intents; schema/ generated here
policy-engine/                    imported from policy-engine-daemon-intents (not edited)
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
| Engine transport | `socket` (AF_UNIX), JSON lines |

## Models: local first, then OpenRouter

Roles are `pllm` and `qllm` (`core/config.py`). For each call the gateway (`core/models.py`) tries the backends in `PIPELINE_BACKENDS` order:

1. **local**: used only when Ollama answers at `OLLAMA_HOST` (`GET /api/tags`, 1.5 s timeout, cached 60 s) **and** `PLLM_MODEL` / `QLLM_MODEL` are pulled (`ollama_has`). Otherwise skipped silently.
2. **cloud**: OpenRouter (`OPENROUTER_MODEL`, default `openrouter/free`) when `PIPELINE_ALLOW_CLOUD=1`, `OPENROUTER_API_KEY` is set and the role is in `PIPELINE_CLOUD_ROLES`. Cloud input is masked by `CloudMasker` (wallet and payee names → `<WALLET_n>`/`<PAYEE_n>`, emails/phones → `<PII_n>`, for the Q-LLM document addresses → `<CADDR_n>`) and the reply is mapped back.

The schema is put in the system prompt, the first JSON object of the reply is validated, one repair attempt is made per backend, then the next backend; then `E_MODEL_UNAVAILABLE`.

## Configuration (`pipeline/.env` or environment)

| Variable | Default | Meaning |
|---|---|---|
| `PIPELINE_BACKENDS` | `local,cloud` | Order of backends; local is probed |
| `PIPELINE_ALLOW_CLOUD` | `0` | Must be `1` for any OpenRouter call |
| `PIPELINE_CLOUD_ROLES` | `pllm,qllm` | Roles allowed on the cloud (drop `qllm` to keep documents local) |
| `OPENROUTER_API_KEY` | — | Never logged or printed |
| `OPENROUTER_MODEL` / `OPENROUTER_MODEL_PLLM` / `OPENROUTER_MODEL_QLLM` | `openrouter/free` | Cloud model, per role if set |
| `OPENROUTER_DATA_COLLECTION` | `deny` | `provider.data_collection` |
| `PLLM_MODEL` / `QLLM_MODEL` / `OLLAMA_HOST` | `qwen2.5:7b-instruct` / same / `http://localhost:11434` | Local models |
| `PIPELINE_DEFAULT_PAYER` | — | Wallet used when the user names none (else the only wallet) |
| `POLICY_ENGINE_SOCKET` | `/run/policy-engine/engine.sock` | Daemon socket (`--socket` on the CLI) |
| `PIPELINE_INTERPRETER_TIMEOUT` | `600` | Seconds before the interpreter process is killed |
| `PIPELINE_NETWORK` | `sepolia` | `sepolia` or `anvil`; the engine's own network setting is what counts |

## Run

```sh
uv sync
uv run python -m pipeline                                   # chat; needs the engine daemon's socket
uv run python -m pipeline --doc invoice.pdf "pay the invoice in \$doc1"
uv run python -m pipeline --socket /tmp/pe/e.sock           # a dev daemon
uv run python -m pipeline.catalog.export                    # regenerate pipeline-outputs/schema/
uv run pytest                                               # offline
PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live     # real models (Ollama or OpenRouter)
```

A dev daemon without a chain (it parses and answers; payments need wallets and a node):

```sh
cd policy-engine && cargo build
./target/debug/policy-engine --store /tmp/pe/store.json --db /tmp/pe/pe.db daemon --socket /tmp/pe/e.sock --network anvil
```

Keep socket paths short: a Unix socket path must be under about 108 bytes.

## Conversation memory

LangGraph state `messages` with `add_messages`, checkpointed by `InMemorySaver` (RAM only, per thread id). It holds the masked user messages and, for each turn, only the P-LLM's own reply plus `[sent: <intents>; engine: <intent>: <code>]`. Read results, rows, transaction hashes and document values never enter it. Before each P-LLM call it is trimmed to the last `memory_messages` (12) messages with `trim_messages`.

The gate grounds literals against the masked user messages kept in `Session.user_texts` (the same window), so "pay alice" in one message and "0.5" in the next both count as typed.
