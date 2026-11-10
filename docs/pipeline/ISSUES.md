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
| I17 | After the f03 merge the engine rejects the pipeline's request shape `{payer, payee, amount}` ("missing or invalid intent", policy-engine D30). `schemas/engine/request.schema.json` and `pipeline/sinks/policy_engine.py` must move to the `pay` intent with `payees`/`amounts` lists and the spool `inbox/` handoff in `docs/PIPELINE-OUTPUT.md`. | f0101_base_pipeline | Open |
| I18 | The engine has no single-name query, so `PolicyEngineSink.payee_saved` runs `payee list` and keeps one answer (D19). Ask the engine owner for `policy-engine payee check <name>` (exit 0 saved, 1 not saved, no other output); then switch `payee_saved` to it. Under the two-user spool setup (policy-engine D59) the login user can't run engine commands at all, so lookups return "unreachable" there until this exists or the pipeline reads `share/directory.json`. | f0101_base_pipeline (request to the engine owner) | Open |
