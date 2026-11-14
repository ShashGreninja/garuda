# Pipeline: Open Issues

| # | Issue | Owner | Status |
|---|---|---|---|
| I1 | The P-LLM emits `{payerAddress, payeeAddress, amount}`; the engine expects `{payer, payee, amount}` (engine ISSUES I1). | f0101_pllm | Resolved in the rebuild (`utilities/eth_transfer`, `schemas/engine/request.schema.json`), not committed yet |
| I2 | The planner is never connected to the interpreter; the Q-LLM path runs only in tests. | f0101_pllm | Resolved in the rebuild (`graph/build.py`), not committed yet |
| I3 | Default P-LLM model `qwen3:8b` isn't installed; only `qwen2.5:7b-instruct` is. | f0101_pllm | Resolved: default is now `qwen2.5:7b-instruct` (`core/config.py`), not committed yet |
| I4 | `pipeline/tests/test_planner_failover.py` fails to import (stale API). | f0101_pllm | Resolved: legacy tests ignored in `pyproject.toml`, listed in TO_DELETE.md |
| I5 | The engine has no machine-readable result; the pipeline can only read exit code 0 / non-zero (E2E-SETUP E1, E5). | engine owners | Proposal |
| I6 | Payer/payee names are only available by parsing `payer list` / `payee list` text, which also prints addresses (E2E-SETUP E2). | engine owners | Proposal |
| I7 | The engine doesn't compile on native Windows (`store.rs` imports `std::os::unix`); a real run needs WSL (E2E-SETUP E4). Not needed for pipeline tests. | engine owners | Proposal |
| I8 | Whether the engine's terminal prompts work when started through `wsl.exe` from a Windows process is unverified. Only matters for a real run. | — | Open |
| I9 | The OpenRouter `provider.data_collection: "deny"` setting must be checked against OpenRouter's current docs before relying on it. Requests with it succeed (D12); whether every routed provider honours it is not verified. | f0101_pllm | Open |
| I10 | `.claude` is a plain file containing `.agents` (git `core.symlinks=false` on Windows), so Claude Code doesn't load the repo skills automatically here. | — | Open |
| I11 | `openrouter/free` routes each call to a different free model, so live behaviour varies run to run. Live tests passed 8/8 on 2026-11-09 but aren't a stable regression signal; pin `OPENROUTER_MODEL` for reproducible runs. | f0101_pllm | Open |
| I12 | `pipeline/hello.py` appeared in the working tree (not created by the agent). Decide whether it stays. | Adarsh_Jha | Open |
| I13 | Nothing of the rebuild is committed. Commit with `commit-and-push` (humanizer, no push requested yet). | Adarsh_Jha | Open |
| I14 | The returned rate has no cache or freshness policy. | f04_exchangeratefetch | Open |
| I15 | The Uniswap API key is supplied through the caller's environment and requires deployment-secret handling. | f04_exchangeratefetch | Open |
| I16 | The provider currently supports only Sepolia ETH/USDC. | f04_exchangeratefetch | Open |
| I17 | After the f03 merge the engine rejects the pipeline's request shape `{payer, payee, amount}` ("missing or invalid intent", policy-engine D30). `schemas/engine/request.schema.json` and `pipeline/sinks/policy_engine.py` must move to the `pay` intent with `payees`/`amounts` lists and the spool `inbox/` handoff in `docs/PIPELINE-OUTPUT.md`. | f0101_base_pipeline | Resolved: the payload is the `pay` intent (D27); the handoff stays `policy-engine run <file>`, not the spool |
| I18 | The engine has no single-name query, so `PolicyEngineSink.payee_saved` runs `payee list` and keeps one answer (D19). Ask the engine owner for `policy-engine payee check <name>` (exit 0 saved, 1 not saved, no other output); then switch `payee_saved` to it. Under the two-user spool setup (policy-engine D59) the login user can't run engine commands at all, so lookups return "unreachable" there until this exists or the pipeline reads `share/directory.json`. | f0101_base_pipeline (request to the engine owner) | Open |
| I19 | Decide the `combined_score` formula (D24) and whether it blocks a document above a user tolerance (f0101_injection used IES > 0.10). Replace `COMBINED_SCORE_PLACEHOLDER`. | f0101_base_pipeline_ocr_injection | Formula and bands implemented (D26). Still open: calibrate the classifier and fit the constants and bands on f0101_injection's held-out set (target: few clean files above 0.15) |
| I20 | Replace the JSON Schemas in `schemas/doc/` with the team's agreed schema once shared, and re-check the macros' exact strings. | f0101_base_pipeline_ocr_injection | Open |
| I21 | The real classifier hasn't run on this branch: tests use a keyword stand-in. Download the model (`uv run python -m pipeline.injection.download`) and rerun the attack PDFs. | f0101_base_pipeline_ocr_injection | Resolved: run on 29 fixtures (`pipeline/tests/results/injection-real-model.md`); found and fixed D25 |
| I22 | `extract.py` runs in the pipeline's own process (Pillow, pypdfium2, LibreOffice). f0101_complete isolates its ingest in a `python -I` worker with rlimits; port that. | f0101_base_pipeline_ocr_injection | Open |
| I23 | `extract.py` (f0101_ocr) has no HTML handler, so `.html` attachments are blocked. f0101_complete renders HTML in headless Chrome for its hidden-content checks; port that or add a handler upstream in f0101_ocr. | f0101_ocr owner | Open |
| I24 | The 29-file sweep used f0101_complete's fixtures, which aren't on this branch (four are copied). Copy the set and its `make_fixtures.py` here so the sweep is reproducible from this branch alone. | f0101_base_pipeline_ocr_injection | Open |
| I25 | The "confirm" band only taints the document (approval warning plus the score as a reason). The typed confirmation of each document address's last 6 characters, as in f0101_complete's review step, isn't built in `graph/build.py`. | f0101_base_pipeline_ocr_injection | Open |
| I26 | The whole intent set is emitted, but the engine answers `unsupported` for `swap`, `mandate`, `deposit`, `tx_control`, `network`, `rate` until it builds them (FEATURES.md "Declared"). Nothing changes on the pipeline side when they go live. | engine owners | Open |
| I27 | The CLI answers an `approve` card with the keystore password only; tag edits on the card (`approve` with `tags[]`, ENGINE-SOCKET D91) aren't offered. | f010102_pllm_interpreter | Open |
| I28 | `openrouter/free` changes model per call; live tests passed 8/8 twice on 2026-11-13 but should run with a pinned `OPENROUTER_MODEL_PLLM` (or local Ollama) before they are a regression gate. | f010102_pllm_interpreter | Open |
| I29 | Root `README.md` still describes the old `pipeline.demo` and unittest commands. Update it (through the humanizer) when this branch is merged. | Adarsh_Jha | Open |
| I30 | The engine should show meta 405/601 (unverified source lines) on the approval card; until then the user sees them only in the pipeline's gate confirmation (policy-engine ISSUES I41). | engine owners | Open |
| I31 | The safety thresholds (r 10/20 %, u 35/50 %, M 0.4, I 1/3) and the level weights were agreed, not measured; tune them on a labelled set of real invoices. | f010103_pllm_interpreter | Open |
| I32 | Changing the safety level does not re-check documents already attached; re-attach them to apply the new level. | f010103_pllm_interpreter | Open |
