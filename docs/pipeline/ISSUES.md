# Issues

| ID | Issue | Owner | Status |
|---|---|---|---|
| I1 | The returned rate has no cache or freshness policy. | f04_exchangeratefetch | Open |
| I2 | The Uniswap API key is supplied through the caller's environment and requires deployment-secret handling. | f04_exchangeratefetch | Open |
| I3 | The provider currently supports only Sepolia ETH/USDC. | f04_exchangeratefetch | Open |
| I4 | `recurring` gained optional `method`, `deposit_cycles`, `align_days` and `skip_missed` (D4, policy engine D87). The pipeline should set `method: "batch_payer"` and the knobs when the user asks for the engine to pay from a deposit, and leave them out otherwise. | f01_pipeline | Open |
| I5 | Emit the D5 contract: every intent in PIPELINE-OUTPUT section 3 with its pydantic model (4.1), `requested_at`, meta 100-106, 200-202, 300-303 and 700-701 where known, `tags[]` suggestions, and `query context` given to the planner before it writes a request. Pass `derived` meta (4xx-6xx) through but never back into the model. | f01_pipeline | Open |
| I6 | Pentest the pipeline for prompt injection that reaches the host (files, processes, network), not only the payload. Run it unprivileged with no write access to its own code (root-owned install, policy-engine phase C) and consider landlock or seccomp. | f01_pipeline | Open |
| I7 | Emit the `wallet` intent (policy engine D98): a `WalletOutput` pydantic model with `action` `add` or `create` and `name`, and no path or password field. The wallet's stub already emits it. | f01_pipeline | Open |
| I8 | Accept ENS names (policy engine D99): a payee containing a dot must be an ASCII `.eth` name (`[a-z0-9-]` labels), and `payee_add` takes `ens` or `address`, exactly one, with `name` optional for `ens`. The wallet's stub already emits both. | f01_pipeline | Open |
