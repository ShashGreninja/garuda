# Local zkAPI stack on anvil (test only)

Starts the server side of zkAPI on the local anvil chain (31337), so the anvil
test client (`../bin/zkapi-clientd-anvil`) can deposit, spend and withdraw fake
ETH. Follows upstream's `scripts/run-v2-acceptance.sh` setup with this tree's
binaries. Not part of the product.

```
anvil 127.0.0.1:8545 (chain 31337)
  └─ Bn254Poseidon, Groth16ProofAdapter, ZkApiVault (native ETH, 1 unit = 1 gwei)
provider 127.0.0.1:43180 + price feed RPC 127.0.0.1:43181   (../provider/run.sh)
zkapi-indexerd 127.0.0.1:43001   watches the vault from its deploy block
zkapi serverd  127.0.0.1:43000   native ETH billing, plain leases from the provider
run/anvil-deployment.json        the deployment file for ZKAPI_ANVIL_MANIFEST (0600)
```

## Run

Complete the [test harness setup](../README.md#quick-start) first. Run commands from the submission’s `source/` directory.

1. Run `bash zkapi_test/zkapi-test.sh wallet`. It starts Anvil on port 8545 with the zkAPI test client and waits at "Press Enter to open the wallet".
2. In another terminal, run `bash zkapi_test/zkapi-test.sh start`. It sees the Anvil
   on 8545, checks it is chain 31337, reuses it and turns on 1 s interval mining
   (`evm_setIntervalMining 1`) so blocks keep coming. Finality then trails the
   head by about 64 blocks (about 64 s).
3. Press Enter in the demo terminal.

Without the wallet, `bash zkapi_test/stack/start.sh` starts its own Anvil with `--block-time 1
--slots-in-an-epoch 1` (finality 2 blocks behind the head).

Stop the stack with `bash zkapi_test/stack/stop.sh`. It stops serverd, the indexer, the provider and an anvil
it started itself. A reused anvil (recorded in `run/anvil.reused`) is left running.
Each start deploys a fresh vault and writes a new deployment file with a new
`deployment_id`, so the client keeps a separate wallet state per run.

start.sh refuses to run if 43000, 43001, 43180 or 43181 is taken, or if 8545
answers with a chain other than 31337.

## Use the test client

```sh
export ZKAPI_ANVIL_MANIFEST="$PWD/zkapi_test/run/anvil-deployment.json"
./zkapi_test/bin/zkapi-clientd-anvil --config-dir ~/.config/zkapi-clientd-anvil \
  config --network anvil \
  --zkapi-binary "$PWD/zkapi_test/bin/zkapi-walletd-anvil" \
  --proof-setup-dir "$PWD/zkapi_test/source/zkapi-walletd/protocol/setup/v2"
```

Fund the client's payment address from an unlocked dev account:
`cast send <address> --value 0.05ether --unlocked --from 0x70997970c51812dc3a010c7d01b50e0d17dc79c8 --rpc-url http://127.0.0.1:8545`.
Dev accounts used here: 0 deploys and owns the vault, 3 is the treasury.

## Fixed values

| What | Value |
|---|---|
| Server signing seeds | state `0x1`, clearance `0x2` (fixed local test seeds, as upstream's acceptance test); public keys from `zkapi signing-keys` |
| Request charge cap | 50000 gwei (as on Sepolia) |
| Note TTL / challenge period | 30 days / 1 day |
| Price feed | `0x0000000000000000000000000000000000001234`, 8 decimals, max age 3600 s (serverd and the deployment file must agree: the client checks `expires_at - updated_at == max age`) |
| Provider management key | `local-only-management-key` (passed to serverd in `ZKAPI_OPENROUTER_MANAGEMENT_KEY`, not argv) |
| Leases | TTL 300 s, settlement grace 2 s, poll 1 s |
| Proof setup | `source/zkapi-walletd/protocol/setup/v2`; hashes written into the deployment file (same as Sepolia's pins) |

No private key is used: deployments go through `eth_sendTransaction` from
anvil's unlocked dev accounts. Everything listens on 127.0.0.1 only.

## Files

| File | What |
|---|---|
| `start.sh` / `stop.sh` | Start and stop the stack (pid files and logs in `../run/`) |
| `deploy.py` | Deploys and links the three contracts from `protocol/contracts/out` |
| `write_manifest.py` | Writes `run/anvil-deployment.json` atomically with mode 0600 |

`PROVIDER_RUN=<path>` replaces `../provider/run.sh` (only for testing the stack alone).
