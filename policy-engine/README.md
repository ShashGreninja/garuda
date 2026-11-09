# Policy engine

The policy engine checks a request from the extraction pipeline against your payer and payee lists and caps, shows you what will happen, and sends it with Foundry's `cast` on Sepolia or a local anvil chain.

`output.json` is the contract between the pipeline and the engine:

```json
{ "payer": "savings", "payee": "alice", "amount": "1.0" }
```

`payee` is either a saved name or a full `0x` address. Unknown fields, malformed addresses and amounts with more than 18 decimals are rejected. The full rules are in [PIPELINE-OUTPUT.md](../docs/PIPELINE-OUTPUT.md).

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
cargo run -- run output.json --network sepolia --tag food
```

`--tag` is the category the user picked before the payment. If the tag does not exist, a
terminal run offers to create it. A script must add it first with `tag add`. Without `--tag`,
the payment is recorded under `uncategorized`.

The engine resolves the names, checks the caps, runs preflight, and prints the approval screen. The screen shows both full addresses, the balance before and after, the most that gas and the whole payment can cost, cap usage, and a testnet notice. Nothing is sent until you answer `y`, and the default answer is cancel. The prompt needs a terminal on both stdin and stdout, so a non-interactive or redirected run sends nothing.

## History and tags

Every payment is recorded in SQLite before it is broadcast, then updated from the receipt. The
default file is `$XDG_STATE_HOME/policy-engine/policy-engine.db`, falling back to
`~/.local/state/policy-engine/policy-engine.db`. Use `--db <path>` for another file.

Tags are a flat list owned by the user. Add one before a payment:

```sh
cargo run -- tag add food
cargo run -- tag list
cargo run -- tag remove food
```

`tag remove` hides the tag and keeps it on past payments.

Read the history:

```sh
cargo run -- log
cargo run -- log --since 7d --tag food
cargo run -- log --month 2026-06
cargo run -- log --payee alice --status pending
cargo run -- log --tx 0x...
cargo run -- log --json
cargo run -- log --csv
```

`--since` and `--until` accept a span (`7d`, `24h`, `30m`), a date (`2026-06-30`), a month
(`2026-06`) or a year (`2026`). `--until` is exclusive. Times are stored in UTC, so convert
the user's local window to UTC before you pass it in.

`log` opens the database read-only, so it cannot change a payment or a cap. `reconcile` is the
only command outside `run` that writes:

```sh
cargo run -- reconcile --network sepolia
cargo run -- reconcile --network sepolia --accept-reverted
```

It checks pending payments that have a transaction hash and leaves the rest alone. A reverted
receipt only stops counting with `--accept-reverted`, which asks for the policy password,
because one RPC provider must not be able to free cap space by itself.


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
cargo run -- run output.json --network anvil
```

The keystore account passed to `payer add` must exist. Import one of anvil's printed dev keys with `cast wallet import`, and use it only on the local chain.

## Tests

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

`tests/render.rs` holds the approval-screen snapshots. `tests/anvil.rs` starts a local chain, creates a throwaway keystore, and checks a transfer, a chain-ID mismatch, insufficient funds, and a mismatched `--from`. The anvil test needs `cast` and `anvil` on `PATH`. The `storage` and `log` unit tests use a temporary database and need no chain.

## Store and history

Config lives in `$XDG_CONFIG_HOME/policy-engine/store.json`, falling back to `~/.config/policy-engine/store.json`. Use `--store <path>` for another file. It holds the payer and payee lists, caps, and the Argon2id hash of the policy password. The old spend ledger in this file is copied into the history database on the first run.

History lives in `$XDG_STATE_HOME/policy-engine/policy-engine.db`, falling back to `~/.local/state/policy-engine/policy-engine.db`. Use `--db <path>` for another file. It holds transaction rows, tags and attachment pointers.

Both files are written with `0600` permissions and are never committed.

## More detail

- [Architecture](../docs/policy-engine/ARCHITECTURE.md)
- [Decisions](../docs/policy-engine/DECISIONS.md)
- [Open issues](../docs/policy-engine/ISSUES.md)
- [Known limits](../docs/policy-engine/INADEQUACIES.md)
