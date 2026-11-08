# Policy engine

The policy engine checks a request from the extraction pipeline against your payer and payee lists and caps, shows you what will happen, and sends it with Foundry's `cast` on Sepolia or a local anvil chain.

The pipeline hands the engine one JSON file per request. Its `intent` field says what kind of request it is, and the engine runs `pay` today:

```json
{ "intent": "pay", "payer": "savings", "payees": ["alice", "0x0000000000000000000000000000000000000002"], "amounts": ["1.0", "0.5"] }
```

Each entry in `payees` is a saved name or a full `0x` address, and `amounts[i]` is what `payees[i]` gets. A file can name up to 10 payees, each only once. The engine rejects a file with no `intent` or an unknown one, unknown fields, lists of different lengths, malformed addresses and amounts with more than 18 decimals. It checks `recurring` files but doesn't run them yet. The full rules are in [PIPELINE-OUTPUT.md](../docs/PIPELINE-OUTPUT.md).

## Install

You need Rust and Foundry.

Rust:

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
```

Foundry:

```sh
curl -L https://foundry.paradigm.xyz | bash
foundryup
```

Check all three tools:

```sh
cargo --version
cast --version
anvil --version
```

## Create a keystore account

The engine never handles a private key. It passes a Foundry keystore name to `cast --account`, and `cast` decrypts the key and signs locally.

Create a new account:

```sh
cast wallet new savings
```

Or import an existing key:

```sh
cast wallet import savings --interactive
```

Both commands ask for a keystore password. Do not pass `--private-key`. The interactive prompt keeps the key out of your shell history and the process list.

## Add a payer and a payee

A payer is a wallet name, its address and the keystore account that signs for it:

```sh
cargo run -- payer add savings 0xYourAddress savings
```

A payee is a name, its address and optional caps:

```sh
cargo run -- payee add alice 0xAliceAddress --tx-cap 0.5 --weekly-cap 1
```

Caps are in ETH. The first cap asks you to create the policy password. That password is separate from the keystore password and is used to override a cap or loosen policy.

List what is saved:

```sh
cargo run -- payer list
cargo run -- payee list
```

## Run a payment

```sh
cargo run -- run ../../pipeline-outputs/valid/pay.json --network sepolia
```

The engine resolves the names, checks the caps, runs preflight, and prints the approval screen. The screen shows both full addresses, the balance before and after, the most that gas and the whole payment can cost, cap usage, and a testnet notice. Nothing is sent until you answer `y`, and the default answer is cancel. The prompt needs a terminal on both stdin and stdout, so a non-interactive or redirected run sends nothing.

With several payees, the screen lists each one with its own amount and cap usage, followed by totals for the whole request. When more than one payee is over a cap, a single policy password covers all of them. One `y` sends the payments one at a time, in file order. If a send fails, the engine stops there: later payments aren't sent, and earlier ones stay sent.

## Networks and RPC

| `--network` | Chain ID | Default RPC |
|---|---|---|
| `sepolia` | 11155111 | `https://ethereum-sepolia-rpc.publicnode.com` |
| `anvil` | 31337 | `http://127.0.0.1:8545` |

Set `POLICY_RPC_URL` to use another HTTP(S) Sepolia endpoint. The value must start with `http://` or `https://`. Do not commit a URL that contains an API key.

Any other network name is rejected, so the engine cannot reach mainnet. Preflight checks the RPC's chain ID before anything is signed.

## Get test ETH

Sepolia faucets are listed in the [eth-clients/sepolia README](https://github.com/eth-clients/sepolia). Some faucets need a login or a minimum balance on another network.

Anvil needs no faucet. Its default accounts are funded, and `anvil_setBalance` can fund any address for a test.

## Run against anvil

Start a local chain:

```sh
anvil
```

In another terminal, add the anvil payer and payee, then run:

```sh
cargo run -- payer add savings <anvil-address> savings
cargo run -- payee add alice <anvil-address> --tx-cap 0.5 --weekly-cap 1
cargo run -- run ../../pipeline-outputs/valid/pay.json --network anvil
```

The keystore account passed to `payer add` must exist. Import one of anvil's printed dev keys with `cast wallet import`, and use it only on the local chain.

## Tests

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

`tests/render.rs` holds the approval-screen snapshots. `tests/anvil.rs` starts a local chain, creates a throwaway keystore, and checks a transfer, a chain-ID mismatch, insufficient funds, and a mismatched `--from`. The anvil test needs `cast` and `anvil` on `PATH`.

## Store

The default path is `$XDG_CONFIG_HOME/policy-engine/store.json`, falling back to `~/.config/policy-engine/store.json`. Use `--store <path>` to choose another file.

The store is written with `0600` permissions, locked for the duration of a run, and never committed. It contains the payer and payee lists, caps, the Argon2id hash of the policy password, and the spend ledger.

## More detail

- [Architecture](../docs/policy-engine/ARCHITECTURE.md)
- [Decisions](../docs/policy-engine/DECISIONS.md)
- [Open issues](../docs/policy-engine/ISSUES.md)
- [Known limits](../docs/policy-engine/INADEQUACIES.md)
