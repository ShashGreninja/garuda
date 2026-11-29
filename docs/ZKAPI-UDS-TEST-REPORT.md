# zkAPI UDS test report (2026-11-27)

## Scope

Recorded checks for the two local HTTP-over-UDS boundaries:

1. Rust wallet proxy → Go `zkapi-clientd` at `<client config dir>/clientd.sock`.
2. Go `zkapi-clientd` → Rust `zkapi-walletd` at `<client config dir>/walletd.sock`.

The wallet proxy forwards completion requests and streams responses. Socket listeners enforce private directories and mode `0600`, reject path collisions, and remove only their own socket on shutdown. The companion source patch is pinned to companion commit `20aa542ae98e767c0507133fd34b12a56f5ccd3d` and protocol commit `8b2d4e3da921f956e1eb6b93afbf722a877c060c`.

## Final results

| Check | Command / method | Result |
|---|---|---|
| Go UDS listener, mode `0600`, and owned-socket cleanup | `go test ./internal/uds ./internal/server ./internal/zkapi -run 'TestHTTPClientUsesPrivateUDSListenerAndListenerOwnsCleanup\|TestListenRecoversStaleSocketAndRejectsPathCollisions\|TestInferenceAPIAcceptsKeylessRequestsOverUDS\|TestCompanionRequestUsesUDSAndBearerAuthentication\|TestClientRequiresCompanionSocketAndHasNoTCPDefault\|TestCompanionSocketPathStaysShortAndProfileScoped\|TestCompanionSocketFailureDoesNotFallBackToTCP' -count=1` | **Passed:** 2 `internal/uds`, 1 `internal/server`, 4 `internal/zkapi` tests. |
| Go CLI package compile | `go test ./cmd/zkapi-clientd -run '^$' -count=1` | **Passed:** package and its tests compiled; no tests were run. |
| Go formatting | `gofmt -d` over the changed Go files, checked for empty output | **Passed:** no formatting changes reported. |
| Rust wallet proxy UDS behavior | `cargo test -p wallet zkapi_proxy::interface_tests -- --nocapture` | **Passed:** 5 tests. Covers P-LLM/Q-LLM routing, the proxy UDS, mock Go-client UDS, streaming decode, unavailable-client errors, and optional local API-key forwarding. |
| Rust formatting | `cargo fmt --all --check` | **Passed.** |
| Pinned Rust companion UDS listener | In the temporary checkout at `/tmp/zkapi-uds-source`: `cargo test -p zkapi-clientd uds_tests --offline` | **Passed:** 3 tests for HTTP over UDS, mode `0600` and cleanup, stale socket recovery, and collision/replacement handling. |
| Companion/protocol patch provenance | `python3 third_party/zkapi/zkapi-clientd/scripts/verify-zkapi-source.py /tmp/zkapi-uds-source 20aa542ae98e767c0507133fd34b12a56f5ccd3d 8b2d4e3da921f956e1eb6b93afbf722a877c060c` | **Passed:** exact revisions and maintained patch diffs verified. |
| Go local-boundary TCP scan | `rg` for TCP listeners/dials in the Go API and companion HTTP source | **Passed:** no TCP listener or dial fallback found in those boundary sources. |
| Rust wallet clippy | `cargo clippy -p wallet --all-targets -- -D warnings` | **Failed on an existing warning:** `ComponentStatus::complete` is unused in `policy-engine/wallet/src/server_manager.rs:39`. No remaining clippy findings were reported in the changed proxy modules. |

## Test coverage details

- Go transport tests use local Unix sockets and mock HTTP handlers. They send representative status, lease, settlement, and wallet-status requests through the production UDS request transport; the mock verifies each method/path and the Bearer token. These are transport checks, not full payment-operation tests. They also test absent-socket failure without TCP fallback, stale-socket recovery, and path collision rejection.
- The Go API test sends a streaming completion request to the actual API handler over UDS with a mocked inference backend.
- Rust wallet tests send both planner and extractor requests through the pipeline’s existing model gateway and the wallet proxy. A mock Go HTTP server on UDS verifies role headers and returns a chunked streaming response. A missing Go socket produces an explicit `503` response.
- Companion tests run the actual pinned Rust listener code, not a mock listener. The Go companion-client test uses a local mock HTTP companion over UDS.

## Iteration notes

Several early test attempts exposed fixture and compile issues and were corrected before the final runs above:

- The first Go helper compile found a duplicate short declaration; corrected, then the focused Go tests passed.
- The first Go API UDS fixture used an invalid empty `messages` array, then a non-stream response for a streaming request; the fixture was corrected and the API test passed.
- The first Rust Go-client mock used `/tmp` directly as the socket parent; the backend correctly rejected its non-private permissions. The test now uses a private `0700` directory and passes.
- The first clippy run also reported two collapsible conditionals in `zkapi.rs`; those were simplified. The final clippy failure is only the pre-existing unused method in `server_manager.rs`.

## Limits

- These were focused tests, not full Go, Rust, or pipeline suites.
- No real provider, Ethereum network, wallet transaction, paid inference request, daemon launch, or binary installation was used.
- Both UDS boundaries were verified separately with mock peers; a full Go-client-plus-companion process session was not run.
- The project setup/install script was not changed or rerun. An already-installed Go binary does not include these source changes until a later build/install step applies the maintained source patches.
- The existing loopback TCP CONNECT relay used for outbound HTTPS traffic remains separate from the two HTTP API boundaries tested here.
