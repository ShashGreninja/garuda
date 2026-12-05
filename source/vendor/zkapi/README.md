# zkapi-source

Source for the zkAPI components used by the EthereumFoundation wallet. The wallet's setup script clones this repo and builds the binaries on the user's machine.

## Contents

- `zkapi-clientd/`: the Go client, version 0.1.6. It's a copy of `third_party/zkapi/zkapi-clientd` from the wallet repo (branch `MVP`, base commit `36018088`) with its uncommitted local changes:
  - UDS-only API
  - `config --edit` asks only for the network (default sepolia)
  - the `funding.go` fix that drops the loopback check on the placeholder origin
  - the updated `companion.patch`
- `zkapi-walletd/`: the Rust companion (prover and wallet). It was made with `zkapi-clientd/scripts/prepare-zkapi.sh`:
  - upstream `ethereum/zkapi` at companion commit `20aa542ae98e767c0507133fd34b12a56f5ccd3d`, protocol submodule at `8b2d4e3da921f956e1eb6b93afbf722a877c060c`
  - `companion.patch` and `protocol-transport.patch` applied, checked by `verify-zkapi-source.py`
  - nested `.git` folders and `.gitmodules` removed, so the tree is plain files
- Proof setup: `zkapi-walletd/protocol/setup/v2/` (`request.pk/.vk`, `withdrawal.pk/.vk`, `manifest.json`). These match the files installed on the build machine.

## Build

```sh
(cd zkapi-clientd && CGO_ENABLED=0 go build -trimpath -ldflags="-X main.version=0.1.6" -o ../out/zkapi-clientd ./cmd/zkapi-clientd)
(cd zkapi-walletd && cargo build --release --locked --bin zkapi && install -m 755 target/release/zkapi ../out/zkapi-walletd)
```

Install them to `~/.local/bin`. Copy `zkapi-walletd/protocol/setup/v2/` to `~/.local/share/zkapi-clientd/proof-setup/`.

## Licences

- `zkapi-clientd`: MIT (`zkapi-clientd/LICENSE`).
- `zkapi-walletd`: `Cargo.toml` declares `MIT OR Apache-2.0`, but the tree has no LICENSE file yet.
