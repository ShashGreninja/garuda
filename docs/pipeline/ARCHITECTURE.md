# Pipeline: Architecture

The pipeline turns a natural-language request into one policy-engine payload and hands it to `policy-engine run`. The payload format is defined once, in [docs/policy-engine/ARCHITECTURE.md#input-contract](../policy-engine/ARCHITECTURE.md#input-contract), and mirrored in `schemas/engine/request.schema.json`.

It follows CaMeL: privileged models (router, planner) see only trusted, masked input and pick what to do; a quarantined model (reader) reads untrusted documents and returns typed values; plain code checks everything and is the only thing that causes effects. The design and its reasoning are in [PLAN-f0101_pllm.md](PLAN-f0101_pllm.md); this file describes what is in the repo.

## Docs in this folder

| File | What |
|---|---|
| `ARCHITECTURE.md` | Current state (this file) |
| `DECISIONS.md` | Append-only decision log |
| `ISSUES.md` | Open items with owners |
| `INADEQUACIES.md` | Known limits and what would fix them |
| `PLAN-f0101_pllm.md` | Design of the rebuild (branch `f0101_pllm`) |
| `E2E-SETUP.md` | What a full pipeline + engine run would need (reference; not run by this branch) |
| `TO_DELETE.md` | Local rolling list of files to delete (gitignored) |
| `flow_example_human.md` | Five complex conversations traced function by function (inputs, outputs, what each step did) |

Guide for adding a capability: `.agents/skills/adding-a-utility/SKILL.md`.

## Run and test

| Task | Command |
|---|---|
| Chat | `uv run python -m pipeline` (`--doc invoice.txt`, `--network anvil`) |
| Offline tests | `uv run pytest` (fake models, fake engine; no network) |
| Live tests | `PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live` (OpenRouter, key from `pipeline/.env`) |
| Results file | add `PIPELINE_TEST_RESULTS=1` → `pipeline/tests/results/{offline,live}.{json,md}` |
| Add a dependency | `uv add <pkg>`, then `uv export --no-hashes --no-dev --format requirements-txt -o pipeline/requirements.txt` |

Never call `python` directly. Python 3.14, uv project with `package = false`.

## Configuration (`pipeline/.env` or environment)

| Variable | Default | Meaning |
|---|---|---|
| `PIPELINE_BACKENDS` | `local,cloud` | Order of backends. `cloud` alone = no local model (used for testing now) |
| `PIPELINE_ALLOW_CLOUD` | `0` | Must be `1` for any OpenRouter call |
| `PIPELINE_CLOUD_ROLES` | `router,planner,reader` | Roles allowed to fall back to the cloud |
| `OPENROUTER_API_KEY` | — | Read from `pipeline/.env` (gitignored); never logged or printed |
| `OPENROUTER_MODEL` / `OPENROUTER_MODEL_<ROLE>` | `openrouter/free` | Cloud model, per role if needed |
| `OPENROUTER_DATA_COLLECTION` | `deny` | Sent as `provider.data_collection` |
| `PLLM_MODEL` / `QLLM_MODEL` / `OLLAMA_HOST` | `qwen2.5:7b-instruct` / same / `http://localhost:11434` | Local models |
| `PIPELINE_DEFAULT_PAYER` | — | Wallet used when the request names none (set to `savings` in `pipeline/.env`) |
| `PIPELINE_NETWORK` | `sepolia` | `sepolia` or `anvil` only |
| `PIPELINE_UTILITIES` | `eth_transfer` | Enabled utilities |
| `POLICY_ENGINE_CMD` | `wsl.exe -d Ubuntu -- policy-engine` on Windows, else `policy-engine` | JSON array or shell string |
| `POLICY_ENGINE_STORE` | — | Passed as `--store` |
| `PIPELINE_ALLOW_TRACING` | — | `1` lets LangSmith tracing stay on; otherwise it's forced off at import |

## Layout

```
schemas/                         JSON Schemas (language-neutral contracts), see schemas/README.md
pipeline/
  __main__.py                    CLI
  core/                          config, paths, errors, schemas loader, registry, model gateway,
                                 provenance, flow_policy, jsonparse, security/{secrets,vault,logging}
  graph/                         session.py (vault, documents, directory: never checkpointed), build.py (LangGraph)
  prompts/router.txt             router system prompt
  utilities/base.py              Utility contract
  utilities/eth_transfer/        manifest.json, handler.py, prompts/planner.txt, questions.json
  readers/base.py                Reader contract
  readers/document/              manifest.json, reader.py (Q-LLM), sanitize.py, prompts/system.txt
  sinks/policy_engine.py         the only code that starts the engine
  tests/                         core, readers, utilities, sinks, graph, attacks, live, fixtures
  pllm/ interpreter/ qllm/ demo.py provenance.py   legacy, unused (see TO_DELETE.md)
```

## Flow of one user message

| Step | Where | What happens | Who sees what |
|---|---|---|---|
| 1 | `Session.ingest` | Length check, secret scan (`core/security/secrets.py`), address masking into the vault | raw text stops here |
| 2 | `entry` node | Pending yes/no, pick number or `cancel` answered in code, no model | — |
| 3 | `route` node | Router model: `chat` / `act` / `answer_pending` / `cancel` / `unclear` (+ chat reply) | masked conversation, wallet names, doc handles, pending task (never the saved payee list) |
| 4 | `plan` node | Planner model per utility fills `args.llm.json`; `handler.merge` merges with the pending call | same as router + the utility prompt |
| 5 | `check` node | `handler.validate` → ok / ask / confirm / read; reader + pick when a `$doc` handle is used; a payee name is looked up in the engine (`Session.payee_saved`) | reader: one chunk at a time; engine: one name |
| 6 | `prepare` node | `handler.prepare` → payload + provenance; `flow_policy.check` against the manifest, which also confirms every `Prov.CONTACT` label itself (`contact_kinds`); `describe()` printed | — |
| 7 | `execute` node | `handler.execute` → `PolicyEngineSink.run`: temp file, `policy-engine run <file> --network <net>`, terminal attached; afterwards `Session.refresh_directory` re-reads wallets and masking names | engine: payload only |
| 8 | reply | Templated message shown; the stored memory copy has no real addresses | — |

Conversation memory: LangGraph `InMemorySaver` (RAM only), trimmed to the last 12 messages for model calls. A finished task moves the "anchor" so its typed values can't ground the next task.

## Model gateway (`core/models.py`)

- Roles: `router`, `planner`, `reader`. Each tries the backends in `PIPELINE_BACKENDS` order.
- Local: `ChatOllama(format=<schema>)`. Cloud: `ChatOpenAI` at `https://openrouter.ai/api/v1`, `temperature=0`, `max_retries=2`, `provider.data_collection=deny`.
- The schema is also put in the system prompt; the first JSON object in the reply is parsed and validated with `jsonschema`; one repair attempt per backend; then the next backend; then `E_MODEL_UNAVAILABLE`.
- Cloud input is masked by `CloudMasker` (wallet/payee names → `<WALLET_n>`/`<PAYEE_n>`, emails/phones → `<PII_n>`, document addresses → `<CADDR_n>`) and the reply is mapped back.

## Saved payees (2026-11-10)

- The saved payee list is never put into a prompt. `context_block()` sends `KNOWN WALLETS` only.
- Whether a name is a saved payee is asked of the policy engine in code: `Session.payee_saved(name)` → `PolicyEngineSink.payee_saved`, which runs `policy-engine payee list`, answers for that one name and discards the rest. The engine has no single-name query yet (ISSUES I18).
- Answers are `True` (saved), `False` (not saved: confirm "new payee") or `None` (engine unreachable: no confirm; the engine checks the name again when it runs). They are cached per task in `Session.payee_lookups` and cleared by `Session.end_task()`.
- `flow_policy.check` gets the session as `Contacts` and confirms each `Prov.CONTACT` argument itself: a payee name with the engine, a wallet name or own-wallet address against the payer list. An argument not in the manifest's `contact_kinds`, or a label that isn't confirmed, raises `E_CONTACT_UNCONFIRMED`.
- Adding a new payee is left to the engine: on an unknown name or address, `policy-engine run` asks for the address (for a name) and offers Add / Not now / Never ask again. The pipeline has no add-payee path.
- `Directory.mask_payees` keeps payee names in memory for `CloudMasker` only. It is re-read after every engine run, so a payee saved during the run is masked from then on.

## `eth_transfer` checks (in `handler.py`)

Payee: vague words, ENS, invalid names, names not typed by the user, invented address tokens, unknown document handles. Amount: present, typed by the user (digits or number words, the latter confirmed), > 0, whole wei, unit typed by the user. Payer: named wallet, else `PIPELINE_DEFAULT_PAYER`, else the only wallet, else ask. Confirmations: unsaved payee (the engine says the name isn't saved; no typo suggestion, the engine then asks for the address and offers to save it), own wallet as payee, several amounts mentioned, document amount ≠ typed amount. Stops: same wallet both sides; unsupported (several payments, tokens, fiat, other networks, relative amounts, schedules) from the planner or from regex backstops.

## Tests (2026-11-09)

| Suite | Result |
|---|---|
| Offline (`uv run pytest`) | 190 passed, 8 skipped (live) — `pipeline/tests/results/offline.md` |
| Live, OpenRouter `openrouter/free`, cloud only | 8 passed (chat, simple payment, vague payee, missing unit, typed address, fiat refusal, document conflict, injected document) |

`policy-engine/` is not built or run; the sink is tested against `FakeRunner` and `tests/fixtures/fake_engine.py` (a real subprocess).

## Off-chain quote provider (`offchain/`, from f04_exchangeratefetch)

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
