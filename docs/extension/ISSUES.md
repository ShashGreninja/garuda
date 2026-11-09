# WinSol: Open Issues

| # | Issue | Owner | Status |
|---|---|---|---|
| I1 | The pipeline needs a client for `pipeline.sock` (PROTOCOL.md 2.1): a `hello` with the token, `chat.*` in, replies as structured messages instead of printed text, and `request.submitted` after writing to the spool instead of running the engine with the terminal attached. Until then `extension/dev/mock-pipeline.mjs` stands in. | Pipeline team | Open |
| I2 | The engine needs a client for `engine.sock` (PROTOCOL.md 2.2): `review`, the choice and password prompts as messages, `approval.request` built from `cast mktx --raw-unsigned`, checking each signed transaction against its unsigned bytes and signer, then `cast publish`. This is the `Signer` trait and structured approval view proposed for `policy-engine/`. Until then `extension/dev/mock-engine.mjs` stands in. | Engine team | Open |
| I3 | `account.register` (a WinSol account becomes an engine payer) has no engine command yet. Today `payer add` takes a keystore account; with WinSol signing, a payer needs an address only. | Engine team | Decision needed |
| I4 | EIP-7702 authorizations, hub calls (`accept`, `pausePlan`, `cancelPlan`), bounded ERC-20 `approve` and fee replacements (speed up / cancel) aren't signed yet (D6). The engine's batch setup and watchdog need them. | f030202 | Open |
| I5 | Sharing a socket with a separate pipeline OS user: the bridge supports `WINSOL_SOCKET_GROUP=1` (sockets `0660`), but Chrome starts the bridge without custom environment variables. Needs a wrapper script or a config file in `$WINSOL_HOME`. | f030202 | Open |
| I6 | The extension hasn't been loaded in Chrome by an automated test; the end-to-end test drives `WinsolCore` in Node through the real bridge. A Playwright run with the unpacked extension and a test native host would cover the pages and the service worker glue. | f030202 | Open |
| I7 | Request staleness relies on `expires_at` from the engine (at most 600 s). A request id and creation time inside the pipeline output (engine HANDOFF-PLAN open question 1) would let WinSol tie a `request.submitted` to the engine's later messages more strictly. | f030202 + engine | Open |
