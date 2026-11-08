# Policy Engine: Open Issues

| # | Issue | Owner | Status |
|---|---|---|---|
| I1 | The pipeline must emit the new contract `{payer, payee, amount}` in place of `payerAddress` / `payeeAddress` (see [PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md)). | f01_pipeline | Open |
| I2 | Sepolia's lifecycle is unconfirmed. The EF's 2025 post gave an end of life of 30 Sep 2026, a secondary source claims an extension through 2027, and the [eth-clients README](https://github.com/eth-clients/sepolia) shows no end date. The chain was live on 2026-11-07. Fallback: Hoodi. | f010202 | Open |
| I3 | `cast send` refuses a `--from` that does not match the `--account` keystore (verified on cast 1.9.0; asserted in `tests/anvil.rs`), so no extra check is needed. | f010202 | Resolved in tests/anvil.rs |
| I4 | Should unlisted payees (one-off or never-ask) get a default cap? Today they have none, and the approval screen only warns. | Romir | Decision needed |
| I5 | A funded Sepolia keystore wallet is needed for the live test. Faucets may need a login. | Romir | Open |
| I6 | `sepolia.drpc.org` rejects Sepolia on its free plan. Don't list it as a fallback. | — | Noted |
| I7 | `send()` parses Foundry's `cast --json` receipt shape, tested on cast 1.9.0. A cast upgrade can change field names or output; decide whether to pin Foundry for the demo and CI, or read receipts over JSON-RPC. | f010202 | Open |
| I8 | Preflight runs its four `cast` calls (chain-id, balance, gas-price, estimate) one after another, each a process spawn plus an RPC round-trip. On publicnode that's a noticeable wait before the approval screen. Chain-id, balance and gas-price could run in parallel threads; estimate needs the funds check first. | f010202 | Open |
| I9 | Implement the `intent` scheme in [PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) (section 5.2): split `input.rs` per intent, make `intent` required, add `contracts/examples/` and tests for both sides. Changes the shared `types.rs` (`Request` becomes an enum). Coordinate with I1 and the recurring branches. | f01_pay + f01_pipeline | Open |
| I10 | Implement the list intents in [PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) (2.4, 3.1): `pay` with `payees`/`amounts` lists and `recurring`. Decide first: the maximum list length and `counts`; the clock and time zone for `starts`; what `"month"` does from the 29th to the 31st; how the weekly cap counts future payments; what runs the later payments; and what happens when one of several sends fails. The approval screen must show each payee with its own amount and schedule. Depends on I9. | f01_pay + f02_recurring | Open |
