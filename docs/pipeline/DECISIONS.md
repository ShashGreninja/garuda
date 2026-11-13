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

### D5. One intent registry with metadata IDs and `requested_at` (2026-11-13)

- **Choice:** the pipeline emits every request, reads included, as an intent from `docs/PIPELINE-OUTPUT.md` section 3, each with `requested_at` (unix seconds of the prompt, the same for every part of one prompt) and optional `meta` keyed by the IDs in section 9. Intents the engine doesn't run yet are emitted anyway and come back `unsupported`. Independent parts of a prompt are separate submits sharing meta 200; dependent parts are a `sequence`. Tags are suggestions in `tags[]`; the card decides. See the policy engine's D91.
- **Reason:** features land in the engine without another pipeline change, and the engine records what was asked and when.


### D6. The Parsed intents the engine now runs (2026-11-14)
- **Choice:** the pipeline keeps emitting the registry unchanged. The engine (policy-engine D97-D101) now runs `mandate`, `deposit`, `tx_control`, the four `config` changes, `recurring.tags[]`, `pay.assets[]` (tokens in the engine's table), `rate` and `swap`, which used to answer `unsupported`. No field changed. A token amount may have at most that token's decimals (USDC 6), or the engine answers `bad_request`. `rate`, `swap` and token payments work on Sepolia only. `network` and `recurring` in tokens still answer `unsupported`.
- **Reason:** the registry was frozen in D5 so this could land in the engine alone.
