# Decisions

### D1. Use the Uniswap Trading API for indicative rates (2026-11-09)

- **Choice:** Fetch exact-input ETH/USDC quotes from `https://trade-api.gateway.uniswap.org/v1/quote`.
- **Reason:** The feature needs a current off-chain rate and does not need to implement pool discovery or swap execution.

### D2. Keep the provider quote-only (2026-11-09)

- **Choice:** Return validated rate data and never sign or broadcast transactions.
- **Reason:** Rate retrieval has a smaller trust and key-management surface and can be consumed independently by other pipeline features.

### D3. Use a provider-owned quote address (2026-11-09)

- **Choice:** Supply a fixed nonzero address internally when the caller does not provide one.
- **Reason:** Uniswap requires `swapper` in the quote schema, but indicative quote callers should not need to own or disclose a wallet address.
### D4. `recurring` may name how it is paid (2026-11-13)

- **Choice:** the `recurring` intent gains optional fields: `method` (`"7702"`, the default, or `"batch_payer"`), and for `"batch_payer"` only `deposit_cycles`, `align_days` (0 to 31) and `skip_missed`. The engine refuses the three with `"7702"`. See `docs/PIPELINE-OUTPUT.md` and the policy engine's D87.
- **Reason:** the policy engine can now pay a schedule from a deposit with its own executor key, besides letting each payee collect. The user picks per request; a pipeline that never sets `method` keeps today's behaviour.

### D6. The pipeline is a helper behind the front end (2026-11-13)

- **Choice:** the pipeline never connects to `engine.sock`. The front end (the terminal `wallet`, later the extension bridge) starts it and talks JSON lines over stdin and stdout: the pipeline answers with requests, and sends a `query` line when it needs engine data mid-plan; the front end forwards it and returns the answer. See the policy engine's D94.
- **Reason:** the approval card and the keystore password stay in the front end the user typed into, and the pipeline needs no socket access.
