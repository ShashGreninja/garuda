# Issues

| ID | Issue | Owner | Status |
|---|---|---|---|
| I1 | The returned rate has no cache or freshness policy. | f04_exchangeratefetch | Open |
| I2 | The Uniswap API key is supplied through the caller's environment and requires deployment-secret handling. | f04_exchangeratefetch | Open |
| I3 | The provider currently supports only Sepolia ETH/USDC. | f04_exchangeratefetch | Open |
| I4 | `recurring` gained optional `method`, `deposit_cycles`, `align_days` and `skip_missed` (D4, policy engine D87). The pipeline should set `method: "batch_payer"` and the knobs when the user asks for the engine to pay from a deposit, and leave them out otherwise. | f01_pipeline | Open |
