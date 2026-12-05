# Testing

Repo-wide rules (test types, tags, blocks) are in `reference/TESTING.md`; the list of tests is generated into `reference/TEST-INDEX.md`. This file keeps the pipeline's suite notes and the history of recorded runs.

## Suites

| Folder | What | Needs |
|---|---|---|
| `tests/catalog/` | every `pipeline-outputs/valid` file parses and round-trips, every `invalid` file fails; field rules; generated schemas current; catalog render | — |
| `tests/interpreter/` | refused constructs, provenance, per-call validation, picks, comprehensions, branching rules, limits, web placeholder; the real child process | — |
| `tests/qllm/` | grounding, unit conversion, suspects, optional fields, merge, bad schema specs | — |
| `tests/gate/` | grounding of payees/amounts/wallets/hashes, confirmations, picks, flow policy, sequence vs parts, envelope and meta | — |
| `tests/engine/test_real_engine.py` | every valid example sent to the **real** `policy-engine daemon` over its socket (empty store, no chain; prompts answered no/cancel); `stale` check | `cd policy-engine && cargo build` (skipped otherwise) |
| `tests/flows/` | whole turns through the LangGraph graph with a scripted model, the in-process interpreter and `fixtures/fake_wallet.py` `FakeEngine` for engine reads; checks the `Released` handed back | — |
| `tests/serve/test_serve.py` | `serve.Server` in-process against `fixtures/fake_wallet.py` `FakeWallet`: hello, strict parsing (`bad_message`), relayed queries, chat/request/steps/plan replies, attach (band, blocked, outside `TMPDIR`), confirm yes/no, only the answer read while waiting, EOF, `note` into memory, `hint`, `safety`, `config`, `ping`, `fallback` | — |
| `tests/serve/test_subprocess.py` | `python -I -m pipeline.serve` from `/` with a cleared environment: hello, non-dumpable, ping, `bad_message`, a line over 1 MiB, EOF | — |
| `tests/ingest/test_documents.py` | contract; extractor tags (txt invisible Unicode, csv, PDF text layer, PDF white text, image and scanned PDF = ocr_only); classifier (chunks, flags, whole chunk, fail closed, masking); every cell of the safety table; white text per level; unverified share; preparation (withheld lines, suspects, secrets); schema file in step; real model; subprocess | tesseract and the downloaded model for some |
| `tests/core/` | secrets, vault, gateway, progress events; model settings (`from_config` strict parsing, per-role primary/fallback, `on_fail`, ping, loopback-only `local.host`) | — |
| `tests/paste/` | bracketed paste, burst timing, invisible characters | — |
| `tests/web/` | URL detection and fetch rules; the Playwright visibility check | Chromium for `test_browser_check.py` (skipped otherwise) |
| `tests/live/` | real models: chat, pay, two requests, typed address, mainnet refusal, invoice end to end, planner schema, Q-LLM | `PIPELINE_LIVE_TESTS=1`, Ollama or OpenRouter key in `pipeline/.env` (`Settings.from_env`) |

```sh
uv run pytest                                                      # offline
PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live            # live
```

## Results

| Run | Result |
|---|---|
| Offline, 2026-11-16 (`the integration baseline`, after `earlier revision`) | 461 passed, 20 skipped |
| Sepolia through the wallet, 2026-11-16 (`earlier revision`) | OpenRouter `inclusionai/ling-3.2-flash:free` for both roles; "could you send rahul half a thousandth of an eth out of my savings wallet" → pipeline confirm of 0.0005 → the engine's card → sent, block 12145580 |
| Offline, 2026-11-16 (`earlier revision`, serve) | 335 passed, 12 failed (contract drift fixed on `earlier revision`), 20 skipped; real engine built |
| Offline, 2026-11-14 (document safety) | 272 passed, 8 skipped (live); tesseract 5.5 and the new model present, so the real-file and real-model tests ran |
| Live, 2026-11-14 | 8 passed (one retry after an OpenRouter rate limit) |
| Offline, 2026-11-13 | 298 passed, 18 skipped (8 live, 10 need tesseract or the downloaded injection model) |
| Live, OpenRouter `openrouter/free` (Ollama not running, so the probe fell through to the cloud) | 8 passed, twice (the results files were removed on development) |
| Real engine daemon (debug build from `development`) | all 15 valid examples accepted by its parser; included in the offline count |
| **End to end on anvil** (`pipeline/scripts/e2e.sh`, removed in D55, release engine, OpenRouter models) | wallet added, reads allowed, payees saved; `pay vinay 0.01 eth` sent; `pay vinay 0.01 and alice 0.02 for rent` → BatchPayer deploy card, then one batched transaction with both payees tagged `rent`; `add payee bob 0x… and pay bob 0.05` → one `sequence` (confirm + policy password, then the card), both steps ok; caps `status`; `insight` total 0.09 ETH (correct); `history`; invoice `$doc1` → user confirmed the document values → card showed the unsaved address and the attached file → sent; an injected text file → blocked at injection score 1.00, no Q-LLM call |
| CLI smoke run against the real daemon (the CLI was removed in D55) | chat reply; `pay alice 0.01 eth` → engine `unknown_payer` (empty store); `show my caps` → `refused` (reads off) |

`openrouter/free` picks a different model per call, so live results are a smoke signal, not a regression gate (ISSUES I11).
