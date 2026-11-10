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
| I14 | Decide the `combined_score` formula (D20) and whether it blocks a document above a user tolerance (f0101_injection used IES > 0.10). Replace `COMBINED_SCORE_PLACEHOLDER`. | f0101_base_pipeline_ocr_injection | Formula and bands implemented (D22). Still open: calibrate the classifier and fit the constants and bands on f0101_injection's held-out set (target: few clean files above 0.15) |
| I15 | Replace the JSON Schemas in `schemas/doc/` with the team's agreed schema once shared, and re-check the macros' exact strings. | f0101_base_pipeline_ocr_injection | Open |
| I16 | The real classifier hasn't run on this branch: tests use a keyword stand-in. Download the model (`uv run python -m pipeline.injection.download`) and rerun the attack PDFs. | f0101_base_pipeline_ocr_injection | Resolved: run on 29 fixtures (`pipeline/tests/results/injection-real-model.md`); found and fixed D21 |
| I17 | `extract.py` runs in the pipeline's own process (Pillow, pypdfium2, LibreOffice). f0101_complete isolates its ingest in a `python -I` worker with rlimits; port that. | f0101_base_pipeline_ocr_injection | Open |
| I18 | `extract.py` (f0101_ocr) has no HTML handler, so `.html` attachments are blocked. f0101_complete renders HTML in headless Chrome for its hidden-content checks; port that or add a handler upstream in f0101_ocr. | f0101_ocr owner | Open |
| I19 | The 29-file sweep used f0101_complete's fixtures, which aren't on this branch (four are copied). Copy the set and its `make_fixtures.py` here so the sweep is reproducible from this branch alone. | f0101_base_pipeline_ocr_injection | Open |
| I20 | The "confirm" band only taints the document (approval warning plus the score as a reason). The typed confirmation of each document address's last 6 characters, as in f0101_complete's review step, isn't built in `graph/build.py`. | f0101_base_pipeline_ocr_injection | Open |
