# Policy Engine: Open Issues

| # | Issue | Owner | Status |
|---|---|---|---|
| I1 | The pipeline must emit the new contract `{payer, payee, amount}` in place of `payerAddress` / `payeeAddress` (see [ARCHITECTURE.md](ARCHITECTURE.md#input-contract)). | f01_pipeline | Open |
| I2 | Sepolia's lifecycle is unconfirmed. The EF's 2025 post gave an end of life of 30 Sep 2026, a secondary source claims an extension through 2027, and the [eth-clients README](https://github.com/eth-clients/sepolia) shows no end date. The chain was live on 2026-11-07. Fallback: Hoodi. | f010202 | Open |
| I3 | `cast send` refuses a `--from` that does not match the `--account` keystore (verified on cast 1.9.0; asserted in `tests/anvil.rs`), so no extra check is needed. | f010202 | Resolved in tests/anvil.rs |
| I4 | Should unlisted payees (one-off or never-ask) get a default cap? Today they have none, and the approval screen only warns. | Romir | Decision needed |
| I5 | A funded Sepolia keystore wallet is needed for the live test. Faucets may need a login. | Romir | Open |
| I6 | `sepolia.drpc.org` rejects Sepolia on its free plan. Don't list it as a fallback. | — | Noted |
| I7 | `send()` parses Foundry's `cast --json` receipt shape, tested on cast 1.9.0. A cast upgrade can change field names or output; decide whether to pin Foundry for the demo and CI, or read receipts over JSON-RPC. | f010202 | Open |
| I8 | Preflight runs its four `cast` calls (chain-id, balance, gas-price, estimate) one after another, each a process spawn plus an RPC round-trip. On publicnode that's a noticeable wait before the approval screen. Chain-id, balance and gas-price could run in parallel threads; estimate needs the funds check first. | f010202 | Open |
| I9 | Batch sends on live Sepolia are untested: `batch plan` and calibration ran against Sepolia (fork plus live reads), but setup and run were only sent on anvil. Needs a funded Sepolia keystore (see I5). | f020202 | Open |
| I10 | The shared BatchExecutor isn't deployed on Sepolia yet (`0x48C841B7502f2962d568482B3D0bb0DcD2fb6446`, CREATE2 salt 0). The first wallet to choose EIP-7702 pays its deploy (1.68M gas), which decides whether 7702 breaks even for that wallet. Decide whether the team deploys it once up front. | f020202 | Decision needed |
| I11 | The recurring pipeline (`f0201_recurringpipeline`) must emit `mandates.json` in the format in [ARCHITECTURE.md](ARCHITECTURE.md#input-mandatesjson). | f0201 | Open |
| I12 | `lib.rs` and `main.rs` changed to add the `batch` subcommand (D33). The f010201 and f010202 owners need to be told. | f020202 | Open |
| I13 | The Glamsterdam repricings (EIP-8037, 8038, 2780) were still being revised and Hoodi's fork was postponed (November 2026). If Sepolia's rules change again, saved profiles go stale until they're re-measured (30 days, or `--recalibrate`). | f020202 | Open |
