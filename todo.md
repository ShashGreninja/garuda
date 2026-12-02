# Chrome extension release checklist

Ship the Chrome extension and its native companion for Ubuntu Chrome and Windows Chrome with Ubuntu WSL. Use the connected tests in [to-add.md](to-add.md) as prior evidence and rerun the release checks on the final packages.

## 1. Close the remaining consumer-facing gaps

- [ ] Add Chain Tor status and controls using the shared engine setting. Reuse the policy-password flow when turning Chain Tor off. Add a separate Model Tor control backed by the extension's host-side model settings. Verify that zkAPI uses its Unix socket and that a failed Tor connection cannot silently retry direct.
- [ ] Show the saved batching mode and recurring method in browser settings. Reuse validated native-host actions and the engine's existing confirmation and password flow. Keep gas calibration available through chat and verify it on a supported testnet.
- [ ] Finish the existing zkAPI setup, inference, funding, top-up, withdrawal, return, and recovery flows. Give users a next step when setup requires a terminal, the client disconnects, or a quote expires. Require fresh approval for a changed or expired quote.
- [ ] Record the scope limits in the consumer setup guide. External-agent access and pre-approved automatic note-expiry withdrawal remain terminal-wallet features.

## 2. Test what users will actually run

- [ ] Run the [full offline CI matrix](.github/workflows/tests.yml) on native Linux with `TEST_REQUIRE_TOOLS=1`. Cover Python, the Rust workspace, the separate `wallet-host` workspace, Forge, extension Node tests, and the generated test index check. Add focused browser and host regressions for the new controls and routing behavior.
- [ ] Run connected Chrome against the real companion on isolated Anvil. Cover payment approval and decline, caps, reconnect during approval, pending-payment controls, invoices and mixed paste, recurring deposits, filtered history export, and RPC changes. Check keyboard navigation, focus in approval windows, and readability at narrow side-panel widths.
- [ ] Exercise zkAPI end to end on isolated Anvil. Verify successful inference and visible disconnect handling, complete both steps of top-up, verify fixed-amount and full returns, and recover an interrupted or reserved operation. Check balances and transaction outcomes on-chain. Verify that zkAPI inference sends no ordinary provider credentials to the pipeline and never falls back to an ordinary provider.
- [ ] Run the live model checks with the release defaults and the document safety classifier installed. Resolve and rerun the Ollama greeting timeout, the activity request that interpreted Ephemery as a wallet, and the invoice check that was blocked by the missing classifier. Complete a funded Sepolia payment and zkAPI smoke check with dedicated test accounts.

## 3. Package, install, and sign off

- [ ] Build a versioned Chrome Web Store ZIP and companion package from the same commit. Include the extension runtime and assets in the Store ZIP and Playwright's pinned Headless Shell for web reading in the companion. Register the native host for the Store extension ID.
- [ ] Verify clean install, upgrade, restart, reconnect, and uninstall on Ubuntu Chrome and Windows Chrome with Ubuntu WSL. Reuse the Linux companion package inside WSL and provide native host registration for Windows Chrome. Confirm that upgrades preserve wallets and settings and that reinstalling restores the connection.
- [ ] Prepare the Store listing, privacy disclosures, reviewer setup steps, and support guide. Record the tested commit, package versions, platforms, and pass/fail evidence below. Release once both install paths pass, the live checks have evidence, and every blocker is closed.

## Prior evidence

The 2026-12-02 runs passed 35 extension Node tests, eight focused Python tests, 63 native-host unit tests, and three native-host integration tests. One live native-host test was skipped. The generated test index check passed.

Connected Chromium reached the real host and engine on isolated Anvil. The browser exercised deposit decline, expired or changed quote handling, a successful deposit, a full private withdrawal, the withdrawal step of top-up, and return-all. It also showed an error when the zkAPI client was unavailable. Browser-opened setup reached the policy-password prompt but required a supported terminal. Successful inference, the deposit step of top-up, a settled fixed-amount return, and recovery still need connected verification.

The live Ollama run recorded seven passes and three failures. The funded Sepolia checks were pending. See the full run details in [to-add.md](to-add.md).

## Final package evidence

| Release check | Tested commit | Store ZIP version | Companion version | Result and evidence |
| --- | --- | --- | --- | --- |
| Native Linux offline CI matrix | | | | Pending |
| Connected Chrome and zkAPI on Anvil | | | | Pending |
| Live models and funded Sepolia | | | | Pending |
| Ubuntu Chrome install and lifecycle | | | | Pending |
| Windows Chrome with Ubuntu WSL install and lifecycle | | | | Pending |
