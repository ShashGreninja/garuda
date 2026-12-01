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

## Build

```sh
cd ~/final_product/zkapi_test
TEST=$PWD
cd "$TEST/source/zkapi-clientd"
PATH=$HOME/.local/go/bin:$PATH CGO_ENABLED=0 go build -trimpath -ldflags="-s -w -X main.version=0.1.6" -o "$TEST/bin/zkapi-clientd-anvil" ./cmd/zkapi-clientd

cd "$TEST/source/zkapi-walletd"
cargo build --release --locked -p zkapi-cli -p zkapi-indexerd --target-dir "$TEST/target"
cp "$TEST/target/release/zkapi" "$TEST/bin/zkapi-walletd-anvil"
cp "$TEST/target/release/zkapi-indexerd" "$TEST/bin/"
```

## Config

Use a separate profile so the real one (`~/.config/zkapi-clientd`, mainnet) is
never touched: `--config-dir ~/.config/zkapi-clientd-anvil` (or
`ZKAPI_CLIENTD_CONFIG_DIR`).

## Still to do

- `stack/`: start anvil, deploy the vault, start the indexer and the local server,
  write the anvil deployment file.
- `provider/`: Ollama provider with fake billing (OpenRouter-style key API,
  `/v1/chat/completions`, `/v1/models`, `/chat/model-tickets`,
  `/chat/pinned-models`) and a fixed ETH/USD price.
- Pointing the wallet at the test client and profile.

## Known pre-existing test failures

`go test ./...` in `source/zkapi-clientd` shows the same 192 failures with and
without the anvil change; they come from our earlier UDS-only patch.


## Relocated test workspace

Reusable test sources, stack/provider scripts, test binaries, and reports now live in this folder. Runtime state (including generated keys/tokens, manifests, databases, and logs) remains in `~/zkapi-anvil-test/run`; new stack runs from here create `zkapi_test/run`. The Rust `target/` build cache was left outside this folder because it is rebuildable and about 3.3 GB. `source/` remains its own Git checkout so its branch, history, and staged test-client changes are preserved.
