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
| I10 | Implement the spool handoff (D28): `policy-engine next`, the inbox checks, copy-claim, SHA-256 replay check in the ledger, a setup script for the `policy-engine` user and `pe-submit` group, and the pipeline's tmp-fsync-rename writer. Changes the shared `main.rs` (new subcommand) and the pipeline's `core/output.py`. Open: request id/creation time in the format (needs I9) and how batches are claimed. Numbered I10 because I9 is on `main`. | f0103_output-decision | Open |
