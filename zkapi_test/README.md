# zkAPI anvil test build

A test-only copy of our zkAPI client for running against a local zkAPI stack on
anvil (chain 31337) with fake ETH. Nothing here is part of the product: not in
`~/final_product`, not on the `zkapi-source` branch, never installed to
`~/.local/bin`.

## Layout

| Path | What |
|---|---|
| `source/` | Separate git clone of `~/zkapi-source`, local branch `anvil-test`, based on the pinned commit `ae9e8653`. No remote, so it can't be pushed by mistake. `git diff ae9e8653` shows every test change. |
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

On a new machine you need Git, Go 1.25+, Rust, Foundry (`anvil`, `cast`, `forge`), Python 3, and Ollama with a model pulled (for example `ollama pull qwen3:8b`). From this folder:

```sh
./zkapi-test.sh setup      # fetch the test client source into source/ and build bin/
./zkapi-test.sh wallet     # terminal 1: anvil and the wallet; wait at "Press Enter"
./zkapi-test.sh start      # terminal 2: provider, vault, indexer and server on that anvil
```

Then press Enter in terminal 1, turn on zkAPI with F7, and fund the client's payment address with `./zkapi-test.sh fund <address>`. `./zkapi-test.sh status` shows what is running; `./zkapi-test.sh stop` stops the stack.

Before you send a request, set the planner to a remote provider in Preferences (F6), for example OpenRouter with `qwen2.5:7b-instruct`. The stack's provider serves the Preferences presets and every installed Ollama model by forwarding them to Ollama. zkAPI carries only remote models (policy-engine D200). A role set to Ollama goes straight to Ollama and never reaches zkAPI, even though the answer looks the same.

`setup` fetches the `zkapi-source` branch from this repo's origin; set `ZKAPI_TEST_SOURCE_REF` for another commit. `bin/`, `source/`, `target/` and `run/` are built locally and never committed.

## Config

Use a separate profile so the real one (`~/.config/zkapi-clientd`, mainnet) is
never touched: `--config-dir ~/.config/zkapi-clientd-anvil` (or
`ZKAPI_CLIENTD_CONFIG_DIR`).

## Known pre-existing test failures

`go test ./...` in `source/zkapi-clientd` shows the same 192 failures with and
without the anvil change; they come from our earlier UDS-only patch.
