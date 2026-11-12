# Pipeline: Architecture

The pipeline turns a natural-language request into one policy-engine payload and hands it to `policy-engine run`. The payload format is defined once, in [docs/PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md), and the `pay` intent the pipeline emits (`{"intent": "pay", "payer", "payees": [one], "amounts": [one]}`) is mirrored in `schemas/engine/request.schema.json` (D27).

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
| Install | `uv sync --locked` (`uv.lock` is committed, with hashes; BUG-012) |
| Add a dependency | `uv add <pkg>` (updates `uv.lock`; commit it), then `uv export --no-hashes --no-dev --format requirements-txt -o pipeline/requirements.txt` |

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
  readers/document/              manifest.json, reader.py (Q-LLM), sanitize.py, ingest.py (file -> OCR -> injection check), prompts/system.txt
  ocr/                           extract.py (verbatim from f0101_ocr), adapter.py (extract.py output -> OCR message)
  injection/                     detect.py (OCR message -> scan message), rules.py, score.py, download.py (from f0101_injection)
  core/doc_contract.py           the OCR and scan messages: pydantic models and content macros
  sinks/policy_engine.py         the only code that starts the engine
  tests/                         core, readers, utilities, sinks, graph, attacks, live, fixtures
  pllm/ interpreter/ qllm/ demo.py provenance.py   legacy, unused (see TO_DELETE.md)
```

## Flow of one user message

| Step | Where | What happens | Who sees what |
|---|---|---|---|
| 1 | `Session.ingest` | Length check, secret scan on the NFKC-folded text (`core/security/secrets.py`), then `Vault.mask`: look-alike hex runs folded to ASCII, typed token literals (`<ADDR_1>`) neutralised to `‹ADDR_1›`, bare 40-hex runs → opaque `<HEX_n>` (shown back to the user, never payable), `0x` addresses → `<ADDR_n>` | raw text stops here |
| 2 | `entry` node | Pending yes/no, pick number (ASCII or other `Nd` digits only) or `cancel` answered in code, no model | — |
| 3 | `route` node | Router model: `chat` / `act` / `answer_pending` / `cancel` / `unclear` (+ chat reply). A `chat` or `unclear` message sent while a task is pending is marked `consumed` and is not task text (pasted text can't ground the payee or amount, D29) | masked conversation, wallet names, doc handles, pending task (never the saved payee list) |
| 4 | `plan` node | Planner model per utility fills `args.llm.json`; `handler.merge` merges with the pending call | same as router + the utility prompt |
| 5 | `check` node | `handler.validate` → ok / ask / confirm / read; reader + pick when a `$doc` handle is used; a payee name is looked up in the engine (`Session.payee_saved`) | reader: one chunk at a time; engine: one name |
| 6 | `prepare` node | `handler.prepare` → payload + provenance; `flow_policy.check` against the manifest, which also confirms every `Prov.CONTACT` label itself (`contact_kinds`); `describe()` printed | — |
| 7 | `execute` node | `handler.execute` → `PolicyEngineSink.run`: temp file, `policy-engine run <file> --network <net>`, terminal attached; afterwards `Session.refresh_directory` re-reads wallets and masking names | engine: payload only |
| 8 | reply | Templated message shown through `Session.display`: control and format characters stripped (keeps newlines and tabs), then tokens unmasked; the stored memory copy has no real addresses | — |

Conversation memory: LangGraph `InMemorySaver` (RAM only), trimmed to the last 12 messages for model calls. A finished task moves the "anchor" so its typed values can't ground the next task. A message refused as unsupported (`E_UNSUPPORTED`, except "several payments") keeps the anchor but is marked `context_only`: it still grounds the payee, but not amounts, units or the backstops (`Session.amount_texts`), so the follow-up the reply asks for goes through (D29). `cancel` with no task also moves the anchor.

## Document path (`--doc`, `Session.add_document_file`)

```
file ─► ocr/extract.py ─► ocr/adapter.py ─► OCR message ─► injection/detect.py ─► scan message ─► verified lines only ─► reader (Q-LLM)
        (f0101_ocr)        {lines: [{tag, content, line}]}   (f0101_injection)     {combined_score, lines: [...]}
```

Both messages are defined once, in `pipeline/core/doc_contract.py`, and mirrored by `schemas/doc/ocr_lines.schema.json` and `schemas/doc/scan.schema.json`. Every entry has a line number; numbers run across the whole document (page after page), unique and increasing. Unknown fields are rejected.

| Tag | OCR message content | Scan message content | Comes from |
|---|---|---|---|
| `verified` | the verified text | the actual line | OCR confirmed every letter/digit (or a txt/md/csv line, which has no visual check) |
| `unverified` | `OCR_UNVERIFIED_CONTENT` ("couldn't detect") | `SCAN_UNVERIFIED_CONTENT` ("unverified") | OCR could not confirm the line; scans and images are always unverified |
| `white_text` | `WHITE_TEXT_CONTENT` ("white text") | `WHITE_TEXT_CONTENT` | OCR found white (hidden) text on the line |
| `injection` | — | `INJECTED_CONTENT` ("injected") | the detector: Unicode tag characters, the extractor rule, or the classifier |

- `combined_score` (`injection/score.py` `combined()`, D26) decides what happens to the file:

  | Part | Formula |
  |---|---|
  | weight `w` | 1.0 for a line (or block) within 2 lines of a line holding an address or an amount with a unit; else 0.6 |
  | `c(p)` | `max(0, (p − 0.10) / 0.90)`: the classifier's block score above a noise floor |
  | hit weight `d` | tag characters 1.0, extractor rule 0.95, white text 0.55; the strongest per line |
  | attack evidence `A` | `1 − Π_blocks (1 − w_b·c(p_b)) · Π_hits (1 − w_i·d_i)` (noisy-OR: one strong signal is enough, however long the file) |
  | coverage gap `C` | `Σ w_i·[unverified_i] / Σ w_i` |
  | `combined_score` | `1 − (1 − A)(1 − 0.5·C)` |
  | decision | below 0.15 proceed; 0.15 up to 0.60 confirm (tainted, the score is the first taint reason); 0.60 and above block (`E_DOCUMENT_BLOCKED`) |

  The constants are reasoned, not fitted (ISSUES I19). The f0101_injection exposure score (IES, an average) is still computed as `ScanResult.exposure`, for comparison only.
- The classifier (`Horizon-Labs/prompt-injection-guard-base`, pinned revision, threshold 0.3, addresses masked) scores blocks of at most `INJECTION_BLOCK_LINES` (40) consecutive verified lines, split evenly so no short leftover block is scored alone (D25), then locates the responsible lines inside a flagged block (unchanged `_attribute` from f0101_injection). Download it once: `uv run python -m pipeline.injection.download`.
- Before OCR, `readers/document/ingest.py` refuses a text file (txt, md, log, csv, tsv) over 64 KiB and any file over 20 MiB from its size alone, and cleans the file name (`sanitize.clean_file_name`: NFKC, no control/format/bidi characters, no mask-token shapes, at most 64 characters). Only the cleaned name is ever shown (D31).
- `ocr/adapter.py` NFKC-folds every line once, so the extractor rule, the classifier and the reader all see the same text; the rule and the classifier's address mask accept `0x` and `0X` (D31).
- `.md` files go through `extract_md`: link targets, reference definitions, HTML comments and HTML tags are removed and the link text kept, so only what a Markdown viewer shows reaches the checks and the reader. The count is a taint reason (D31).
- `.docx`/`.xlsx` are checked from the ZIP directory before any member is inflated (`extract._zip_guard`: at most 50 MiB unpacked, 5,000 parts, a 100:1 ratio per part over 1 MiB) (D31).
- `readers/document/ingest.py` keeps only `verified` lines for the reader. The document is tainted (approval warning) when any line was not verified, the file had no visual check (txt, md, csv), the extractor removed invisible characters or hidden Markdown parts. `taint_reasons` hold line numbers and labels only, and the pick screen shows them as the candidate's flag.
- Addresses the extractor rule caught (`suspect_addresses`) are dropped by the reader even if they also appear on a verified line.
- Fail closed: OCR failure, unsupported type, a failed or unavailable classifier, `combined_score` at or above 0.60, or no verified line at all → `E_DOCUMENT_BLOCKED`, nothing from the file is read. In the CLI a blocked `--doc` stops start-up (exit 2).
- System tools: `tesseract` 5.x (render/OCR cross-check; without it the PDF path is pixel-only and every line is unverified) and LibreOffice `soffice` (DOCX/XLSX → PDF; without it those files become one unverified line).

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

Payee: vague words, ENS, invalid names, names not typed by the user, invented address tokens, unknown document handles, the zero address and precompiles `0x01`-`0x0a`, `0x100` (`E_BURN_ADDRESS`, typed or picked from a document). Amount: present, typed by the user (digits or number words, the latter confirmed), > 0, at most the unit's decimals, converted to wei with integer arithmetic (no rounding), unit typed by the user. Payer: named wallet **only if the user typed it**, else `PIPELINE_DEFAULT_PAYER`, else the only wallet, else ask. Confirmations: a different unit word anywhere in the task text unless the number is written right before the chosen unit; quoted, forwarded or "summarise/translate this" wording (`QUOTED`: names the payee, amount and payer); unsaved payee (the engine says the name isn't saved; no typo suggestion, the engine then asks for the address and offers to save it); own wallet as payee; several amounts mentioned; document amount ≠ typed amount. Stops: same wallet both sides; unsupported (several payments, tokens, fiat, other networks, relative amounts, schedules) from the planner or from regex backstops, which skip "from/to <wallet>" and "<wallet> wallet" so a wallet called `daily` isn't a schedule. Only well-formed amounts and names are echoed into a question; other planner text is cleaned or left out.

## Tests (2026-11-09)

| Suite | Result |
|---|---|
| Offline (`uv run pytest`) | 190 passed, 8 skipped (live) — `pipeline/tests/results/offline.md` |
| Offline, 2026-11-11 (branch `f0101_base_pipeline_ocr_injection`) | 273 passed, 8 skipped; `pipeline/tests/ingest/` adds 81 (contract, adapter, detector with a keyword classifier, combined score, real PDFs through tesseract, and `test_real_model.py`, skipped unless the model is downloaded) |
| Real injection model on 29 fixture files | `pipeline/tests/results/injection-real-model.md` |
| Live, OpenRouter `openrouter/free`, cloud only | 8 passed (chat, simple payment, vague payee, missing unit, typed address, fiat refusal, document conflict, injected document) |
| Offline, 2026-11-12 (branch `Pentest_fixes`, after the pentest fixes D27-D34) | 487 passed, 132 skipped, 5 xfailed (BUG-026, accepted). `pipeline/tests/pentest/` and `attacks/test_pentest_redteam.py` now assert the fixes |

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
