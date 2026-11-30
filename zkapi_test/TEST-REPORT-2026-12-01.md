# zkAPI anvil recovery session — 2026-12-01

## Scope and outcome

This report records the resumed anvil test, the changes made while diagnosing the stuck withdrawal, the decisions taken, and the state left behind. Testing stopped at the user's request so the issue could be documented.

The wallet's W9 quote-expiry fix was already present in the working tree when this session began. Its unit tests had passed in the preceding session, but the live money-move flow was not verified. This session found a test-companion RPC restriction that blocked confirmation after an on-chain withdrawal. A test-only Rust change was built and installed; a focused regression test passed. Recovery then stopped at a separate service-start failure. A test-only Go recovery exception was started but not completed, tested, or built.

No product code in `final_product` was changed during this session. The anvil transaction below had already been submitted before this session resumed. No additional payout was submitted during the diagnosis or attempted recovery.

## State inherited when this session began

The repository already had uncommitted changes in these files:

- `pipeline/core/models.py`
- `pipeline/tests/core/test_zkapi_routing.py`
- `policy-engine/wallet/Cargo.toml`
- `policy-engine/wallet/src/server_manager.rs`
- `policy-engine/wallet/src/zkapi.rs`
- `policy-engine/wallet/src/zkapi_admin.rs`
- `policy-engine/wallet/src/zkpanel.rs`

The prior session notes say these changes cover the F7 panel and status updates, note #0 handling, withdrawal/top-up reservation and resume, terminal fallback, isolated mode files, zkAPI constrained decoding, and W9 quote approval. They are not edits from this session and were not reverted.

The documented live test state was a reserved withdrawal of 0.003924709 ETH to anvil dev account 9. The transaction hash is `0xd382345ff84e4c0fd7645eb8add2e2fb1f858888aa51b03da96a7148e3abca48`.

## Diagnosis

The anvil manifest points to `http://127.0.0.1`. The test walletd companion's withdrawal confirmation RPC helper accepted only HTTPS. When the Go client reached confirmation, the companion rejected the anvil URL before making the RPC request. The Go client had already saved phase `confirming`, so the withdrawal remained stuck there even though the on-chain receipt succeeded and the finalized block advanced beyond it.

The verified receipt was successful in block 4541. The observed anvil head was above block 5,000, and dev account 9's balance included the exact 0.003924709 ETH payout. The Go client's read-only withdrawal status still reported `confirming` and said local recovery remained.

After rebuilding the companion, recovery could not complete because its menu service exited with `zkAPI service stopped unexpectedly`. At the time of the last process check, the walletd and Go client daemon were stopped; anvil and the indexer were still running. The cause of this second failure was not established.

## Changes made in the isolated test workspace

These paths are under `/home/abhilash-a-kulkarni/zkapi-anvil-test/source`, outside the product repository.

1. `zkapi-walletd/crates/zkapi-clientd/src/oa_withdrawal.rs`
   - Added `withdrawal_rpc_url_allowed`.
   - Kept HTTPS valid on supported networks.
   - Allowed HTTP only when `chain_id == 31337` and the host parses as a loopback IP.
   - Continued rejecting URL credentials and fragments.
   - Added a unit test for IPv4/IPv6 loopback acceptance, non-loopback HTTP rejection, URL credential/fragment rejection, production HTTP rejection, and HTTPS acceptance.

2. Built and installed `zkapi-walletd-anvil` from that source. Preserved the previous executable as `bin/zkapi-walletd-anvil.before-loopback-20261201`.

3. `zkapi-clientd/cmd/zkapi-clientd/configured_runtime.go`
   - Began an anvil-only exception to allow the daemon to start while a withdrawal is reserved, printing that inference remains paused so the recovery menu can be reached.

4. `zkapi-clientd/cmd/zkapi-clientd/configured_runtime_test.go`
   - Began adding a table field and an anvil recovery case for that exception.
   - **This edit is unfinished.** Existing unkeyed table rows were not all updated for the new field, so the test file is expected not to compile. No Go test or Go build was run, and no replacement Go client binary was installed.

## Decisions and operational actions

- Kept the HTTP exception confined to the anvil test companion and chain ID 31337. The product wallet and production RPC policy were left unchanged.
- Tried an anvil-only Go startup exception so the recovery service could start with a reserved withdrawal while inference remained paused. This was a test-workaround attempt, not a product decision; it remains unfinished and unverified.
- Rebuilt the companion after preserving its old binary, then retried recovery from the wallet's policy-authorized menu.
- One relaunch briefly used the default engine socket and displayed a Sepolia setup screen. That wallet process was stopped immediately; no configuration was changed and no transaction was sent from it. The later wallet relaunch used the temporary demo engine socket on chain 31337.
- The throwaway demo policy password was entered only on the visible authorization card. It is omitted from this report.
- No private key, seed phrase, or keystore contents were read, printed, or changed.
- Stopped the remaining checklist after the user asked to pause testing and document the work.

## Verification

Passed during this session:

- Focused Rust regression test `withdrawal_rpc_allows_http_only_for_loopback_anvil`: 1 passed.
- Release build of `zkapi-cli` / `zkapi-walletd-anvil`: succeeded.
- The already-submitted withdrawal's receipt and destination balance were read from local anvil and matched the expected payout.

Not verified:

- The rebuilt companion did not complete withdrawal recovery; the menu service exited unexpectedly.
- The W9 quote re-quote and approval flow was not exercised live.
- The Go test-only startup change has not compiled or run.
- The remaining Fund, Return, Top up, lock-out, onboarding, and restart checks were not completed.

Prior-session test results recorded in `context.md` and the scratchpad include the invoice planner/extractor routing, inference billing, panel display and no-fallback checks, and the policy-password decline/wrong-password checks. The prior wallet test run recorded the new W9 unit tests passing, clippy clean, and one known unrelated helper ownership failure.

## Remaining work

1. Finish or discard the incomplete Go test-only change before building anything from that source tree.
2. Reproduce and diagnose why the rebuilt recovery menu's local service exited.
3. Complete recovery without authorizing a second payout, then verify the live W9 path.
4. Resume the remaining anvil-only checklist and update the final test results.
