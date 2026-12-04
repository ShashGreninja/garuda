# zkAPI anvil test build

This test harness runs a local zkAPI stack on Anvil (chain 31337) with fake ETH. It builds the test client and server in `zkapi_test/bin/` and uses a separate configuration profile.

## Layout

| Path | What |
|---|---|
| `source/` | An Anvil-capable zkAPI test checkout. `setup` uses it if present, or fetches it into this directory. |
| `bin/zkapi-clientd-anvil` | Test Go client (built from `source/zkapi-clientd`) |
| `bin/zkapi-walletd-anvil` | Test companion: the `zkapi` binary from `source/zkapi-walletd` (it also runs the local server, `zkapi serverd`) |
| `bin/zkapi-indexerd` | Indexer that watches the vault on anvil |
| `target/` | Rust build output (rebuildable, safe to delete) |

## What the test build changes

All of it applies only to the `anvil` network / chain 31337. Mainnet and Sepolia
behave exactly as in the product client.

**Go client (`source/zkapi-clientd`)**
- New network `anvil` (chain 31337). Its deployment is read from the file in
  `ZKAPI_ANVIL_MANIFEST` (absolute path, 0600, owned by you) instead of being
  built in, because a local deployment changes every run (`internal/zkapi/anvil.go`).
- Every URL in that file (RPC, server, indexer, provider, issuer) must be
  `http://<loopback IP>:<port>`.
- On anvil: plain HTTP to loopback only (`internal/relay/anvil_loopback.go`),
  walletd is started without `--require-oa-org-key-source`, without the OA
  verifier and without the CONNECT proxy (that proxy refuses loopback by design).
- `config`/`start`/`init` accept `--network anvil`; the verifier URL for anvil is
  a placeholder that is never contacted.

**walletd (`source/zkapi-walletd`)**
- On chain 31337 only: the OA bridge lease accepts the local server's plain
  (`openrouter`) leases, which carry no OA station evidence.
- On chain 31337 only: no CONNECT proxy is required (and none may be set).

## Quick start

On a new machine you need Git, Go 1.25+, Rust, Foundry (`anvil`, `cast`, `forge`), Python 3, and Ollama with a model pulled (for example `ollama pull qwen3:8b`). Run the following from the submission’s `source/` directory.

```sh
bash zkapi_test/zkapi-test.sh setup
bash zkapi_test/zkapi-test.sh wallet  # terminal 1: wait at "Press Enter"
bash zkapi_test/zkapi-test.sh start   # terminal 2: start the local stack
```

Press Enter in terminal 1, turn on zkAPI with F7, and fund the test client with `bash zkapi_test/zkapi-test.sh fund <address>`. The same script accepts `status` and `stop`.

Before you send a request, set the planner to a remote provider in Preferences (F6), for example OpenRouter with `qwen2.5:7b-instruct`. The stack's provider serves the Preferences presets and every installed Ollama model by forwarding them to Ollama. zkAPI carries only remote models (policy-engine D200). A role set to Ollama goes straight to Ollama and never reaches zkAPI, even though the answer looks the same.

The test checkout must contain `zkapi-clientd/internal/zkapi/anvil.go`. The bundled production source in `vendor/zkapi/` lacks this test-only support. On a fresh checkout, supply an Anvil-capable source URL and ref through `ZKAPI_TEST_SOURCE_URL` and `ZKAPI_TEST_SOURCE_REF` before running `setup`. The script otherwise tries `zkapi-source` on the repository’s `origin`. The fetched source, binaries, build output, and run state stay under `zkapi_test/`.

## Config

Use a separate profile so the real one (`~/.config/zkapi-clientd`, mainnet) is
never touched: `--config-dir ~/.config/zkapi-clientd-anvil` (or
`ZKAPI_CLIENTD_CONFIG_DIR`).

## Known pre-existing test failures

`go test ./...` in `source/zkapi-clientd` shows the same 192 failures with and
without the anvil change; they come from our earlier UDS-only patch.
