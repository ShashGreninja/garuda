# Policy engine

The policy engine checks a request from the extraction pipeline against your payer and payee lists and caps, shows you what will happen, and sends it with Foundry's `cast` on Sepolia or a local anvil chain.

The pipeline hands the engine one JSON file per request. Its `intent` field says what kind of request it is, and the engine runs `pay` today:

```json
{ "intent": "pay", "payer": "savings", "payees": ["alice", "0x0000000000000000000000000000000000000002"], "amounts": ["1.0", "0.5"] }
```

Each entry in `payees` is a saved name or a full `0x` address, and `amounts[i]` is what `payees[i]` gets. A file can name up to 100 payees, each only once. The engine rejects a file with no `intent` or an unknown one, unknown fields, lists of different lengths, malformed addresses and amounts with more than 18 decimals. It checks `recurring` files but doesn't run them yet. The full rules are in [PIPELINE-OUTPUT.md](../docs/PIPELINE-OUTPUT.md).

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

Caps are in ETH. Adding a payee asks for the policy password, or asks you to create one if you haven't yet. That password is separate from the keystore password and is used to add payees, override a cap or loosen policy.

List what is saved:

```sh
cargo run -- payer list
cargo run -- payee list
```

## Run a payment

```sh
cargo run -- run ../../pipeline-outputs/valid/pay.json --network sepolia --tag food
```

`--tag` is the category the user picked before the payment. If the tag does not exist, a
terminal run offers to create it. A script must add it first with `tag add`. Without `--tag`,
the payment is recorded under `uncategorized`.

The engine resolves the names, checks the caps, runs preflight, and prints the approval screen. The screen shows both full addresses, the balance before and after, the most that gas and the whole payment can cost, cap usage, and a testnet notice. Nothing is sent until you answer `y`, and the default answer is cancel. The prompt needs a terminal on both stdin and stdout, so a non-interactive or redirected run sends nothing.

With several payees, the screen starts with a reminder of your batching mode. Then it lists every transaction with its payments, amounts and cap usage, followed by the totals. When more than one payee is over a cap, a single policy password covers all of them. Use the arrow keys and Page Up/Down to scroll. Nothing is sent until you press `y`. Press `m` to use another mode for this run; it asks for the policy password, and three wrong tries cancel the run.

After `y`, the engine sends every transaction and watches them. If one isn't mined after 3 blocks, it tells you what's waiting behind it and asks what to do: wait, speed it up with fees 12.5% higher, cancel it, or stop watching. At the end it lists every payment by id (like `R-bec6155f-C1-P3`) with its address, amount and outcome, then the ones that weren't paid.

When a send fails, or you stop watching, the payment stays pending and still counts toward the payee's weekly cap. Settle it with:

```sh
cargo run -- clear-pending --network sepolia
```

The command looks up each pending payment's transaction hash, or a hash you give it. If there's no receipt, you say whether it was paid. Answering "not paid" needs the policy password.

## History and tags

A single-payment `run` (and `next` for a `pay` request) is recorded in SQLite before it is
broadcast, then updated from the receipt. The default file is
`$XDG_STATE_HOME/policy-engine/policy-engine.db`, falling back to
`~/.local/state/policy-engine/policy-engine.db`. Use `--db <path>` for another file.

The weekly cap still counts the ledger in `store.json` for every command, so it also covers
multi-payee and batch payments, which do not write a history row yet (D66, I34).

Tags are a flat list owned by the user. Add one before a payment:

```sh
cargo run -- tag add food
cargo run -- tag list
cargo run -- tag remove food
```

`tag remove` hides the tag and keeps it on past payments. If you pass `run --tag` a tag that
doesn't exist yet, the engine asks at the terminal whether to create it, and saves it only if
you approve the payment.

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
only command in the history database outside `run` that writes:

```sh
cargo run -- reconcile --network sepolia
cargo run -- reconcile --network sepolia --accept-reverted
```

It checks pending payments that have a transaction hash and leaves the rest alone. A pending
row has a hash when `cast send` failed after printing a receipt. A reverted receipt changes the
row only with `--accept-reverted`, which asks for the policy password, because one RPC provider
must not be able to rewrite the record by itself. `reconcile` writes to the history and nothing
else, so to settle the pending entry that still counts toward the cap, use `clear-pending`.

## Run as a separate user (spool)

The setup script moves the engine's state to its own OS user, `policy-engine`, so the pipeline and anything else you run can't edit your store or use your keystore. The pipeline drops requests into an inbox it can write to but can't read, and you claim them one at a time with `pe next`. This works on Linux, or on WSL with the engine and the pipeline both in the Linux filesystem.

```sh
cd policy-engine/engine && cargo build --release && cd ../..
sudo policy-engine/scripts/setup-engine-user.sh   # pass cast's path if it isn't in ~/.foundry/bin
```

The script creates the `policy-engine` user and the `pe-submit` group and adds you to the group. It lays out `/var/lib/policy-engine`, copies `cast` and `policy-engine` into `/usr/local/bin`, lets you run the engine as that user without typing your sudo password, and installs `pe`, a wrapper for `sudo -u policy-engine policy-engine`. You can run it again safely. At the end it prints what's left to do: log out and back in, set the policy password, move your keystores and store across, and point the pipeline at the inbox.

The engine still asks for your keystore password on every send, and for the policy password before anything that adds a payee or loosens policy. Set the policy password straight after setup with `pe password set`.

After that, every engine command goes through `pe`:

```sh
pe payee list
pe next --network sepolia
```

`pe next` claims the oldest request in `/var/lib/policy-engine/spool/inbox`, copies it into the engine's own folder, and runs it the way `run` does, with the same checks, approval screen and password. The copy goes to `spool/done/` if anything was signed and to `spool/rejected/` if nothing was. While a payment's outcome is unknown it stays in `spool/processing/`; settle it with `pe clear-pending`. A `recurring` request goes to `done/`, and `pe next` prints the `pe batch plan` command for it. `sudo` passes `POLICY_RPC_URL` through and drops the rest of your environment.

`pe next` also takes `config` requests, where the pipeline proposes adding or removing a payee, changing a cap or adding a tag. It lists the changes and applies them only if you say yes, and it asks for the policy password when a change adds a payee, raises or removes a cap, or removes a payee that has one.

The pipeline can also read from the engine with `pe query`, which prints JSON. It answers only after you turn reads on, and they stay on until you turn them off:

```sh
pe pipeline allow          # asks for the policy password; `pe pipeline deny` turns reads off
pe query directory
pe query caps --network sepolia
pe query schema
pe query sql "SELECT payee_name, SUM(amount_gwei) AS total_gwei FROM transactions WHERE status IN ('sent','confirmed') GROUP BY 1"
```

`query sql` runs one read-only `SELECT` over the `transactions`, `tags` and `transaction_tags` tables and refuses anything else. The pipeline's model writes that query from your question and `query schema`, and it never sees the rows.

To check the separation, run these as your login user:

```sh
cat /var/lib/policy-engine/.config/policy-engine/store.json   # Permission denied
ls /var/lib/policy-engine/spool/inbox                         # Permission denied
echo '{}' > /var/lib/policy-engine/spool/inbox/test.json      # works
cat /var/lib/policy-engine/share/directory.json               # works: names and addresses only
```

## Approve in WinSol

With the WinSol extension and `winsol-bridge` running, `serve` moves the approval screen and the signing from the terminal into the browser. The keys stay in WinSol's vault and never reach the engine.

```sh
cargo run -- serve --network sepolia
```

The engine connects to `$WINSOL_HOME/engine.sock` (default `~/.winsol`) and retries every 2 seconds until the bridge is up. When the extension asks it to review a spool request, it runs the same checks as `run` (names, caps and the policy password, which WinSol asks for), builds one unsigned transfer per payment and sends them to WinSol for approval. Before publishing, it checks that each signed transaction is the one you approved and that the payer signed it. A review that arrives while another request is waiting is queued and handled next. `--one <id>` handles one request and exits. Payee names must already be saved, and a bare address is paid as a one-off payee with no cap. Recurring requests still go through `batch`.

## Batching mode

A request with several payees runs in the mode you saved:

| Mode | How it sends | If one payment fails |
|---|---|---|
| A | One transaction per payment | The other payments still go through |
| B (default) | One batch transaction | Nobody is paid |
| B.1 | Batches in chunks | Only that payment's chunk goes unpaid |
| B.2 | Batches in chunks | Only that payment is skipped, and its ETH comes back in the same transaction |

Choose the mode, and each wallet's batching method, with:

```sh
cargo run -- settings
```

Every change asks for the policy password. If you don't have one yet, it asks you to create one first.

The first time a wallet sends a batch, the engine asks how it should batch: through a BatchPayer contract you deploy once, or through an EIP-7702 delegation of the wallet itself. Each setup has its own approval screen. Payees that are contracts are always paid in separate transactions. The approval screen also says when mode A would cost less gas for that run.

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

## Recurring payments

`batch` reads the pipeline's `recurring` output, such as [`pipeline-outputs/valid/recurring.json`](../pipeline-outputs/valid/recurring.json):

```json
{
  "intent": "recurring",
  "payer": "savings",
  "payees": ["alice", "0x0000000000000000000000000000000000000002"],
  "amounts": ["0.1", "0.25"],
  "starts": ["2026-12-01", "2026-12-15"],
  "every": ["week", "month"],
  "counts": [4, 6],
  "caps": ["0.15", "0.25"]
}
```

Each payee becomes one mandate. It pays that amount every `day`, `week` or `month` from its start date, `counts` times, and never more than its cap. The mandate's id, which `pause`, `resume` and `clear-pending` take as `<id>`, is the payee name with spaces turned into `_`. For an address it's `addr-` plus the first 8 and last 4 hex digits. Dates are UTC, and a start date can't be earlier than the day of the first `batch run`. Payee names must already be in your payee list.

### Should you batch?

```sh
cargo run -- batch plan recurring.json --network sepolia
```

This sends nothing. It measures gas on a local anvil fork of the network and prices the whole schedule four ways: separate transfers, one recurring contract per mandate, a BatchPayer contract, and an EIP-7702 delegated wallet. It recommends batching only when that beats the cheaper of the first two, and it names the execution day where batching breaks even. Payments due on different days batch together only if you let them go a few days early with `--align-days`.

Sepolia uses Glamsterdam gas pricing, where deploying a contract is expensive, so batching there usually needs many payees a day or many cycles. The plan prints the numbers for your schedule.

### Set it up and pay

```sh
cargo run -- batch setup recurring.json --network sepolia
cargo run -- batch run recurring.json --network sepolia
```

`setup` explains both batching methods and their risks, then lets you pick one or cancel. The BatchPayer contract is the safer choice. The EIP-7702 delegation costs less, but it lets code act for your whole wallet until you run `batch revoke`.

`run` pays every cycle that's due. It checks the caps for each payment, shows one approval screen with every payment and full addresses, and sends nothing until you answer `y`. If a send fails and the outcome is unknown, those cycles stay blocked until you run `batch clear-pending`.

Missed a few cycles? `batch run --skip-missed` pays only the latest overdue cycle of each mandate. The earlier ones are listed on the approval screen and never paid. `batch pause <file> <id>` stops one mandate. `batch resume <file> <id>` starts it again and skips the cycles it missed while paused, unless you add `--pay-missed`.

`batch calibrate` measures gas again. Progress and the gas measurements live in `batch.json`, next to `store.json`. Don't commit it.

## Tests

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

`tests/render.rs` holds the approval-screen snapshots. `tests/anvil.rs` starts a local chain, creates a throwaway keystore, and checks a transfer, a chain-ID mismatch, insufficient funds, and a mismatched `--from`. The anvil test needs `cast` and `anvil` on `PATH`. The `storage` and `log` unit tests use a temporary database and need no chain.

`tests/spool.rs` runs `policy-engine next` on a temporary spool with no chain. It covers an empty inbox, an invalid request, a `recurring` request and a `pay` that fails before signing, and checks the `share/directory.json` export.

`tests/winsol.rs` runs the `serve` request flow against anvil, with a fake bridge that signs with a test key. It covers an approved payment, a rejected one, a signature over a different payee, an over-cap payment that needs the password, and an unknown payee name.

`tests/multi_anvil.rs` sends multi-payee runs on a local chain: a B.2 refund, a reverted chunk that doesn't block the next one, a failed broadcast whose nonce is reused, a stuck transaction that is sped up, and one that is cancelled.

`tests/batch_anvil.rs` runs batching on two local chains, one with mainnet's current rules (`--hardfork osaka`) and one with Sepolia's (`--hardfork amsterdam`). It also checks that the embedded contract bytecode matches what `forge` builds, so it needs `forge` on `PATH` too. The contracts have their own tests:

```sh
cd ../contracts && forge test
```

## Store and history

Config lives in `$XDG_CONFIG_HOME/policy-engine/store.json`, falling back to `~/.config/policy-engine/store.json`. Use `--store <path>` for another file. It holds the payer and payee lists, caps, the Argon2id hash of the policy password, and the spend ledger the weekly cap counts.

History lives in `$XDG_STATE_HOME/policy-engine/policy-engine.db`, falling back to `~/.local/state/policy-engine/policy-engine.db`. Use `--db <path>` for another file. It holds transaction rows, tags and attachment pointers, and the ledger is copied into it once on the first run.

Both files are written with `0600` permissions and are never committed.

When the engine runs as its own user, every save also writes `share/directory.json`, which holds the payer and payee names and addresses and nothing else. The pipeline reads saved names from there.

## More detail

- [Architecture](../docs/policy-engine/ARCHITECTURE.md)
- [Decisions](../docs/policy-engine/DECISIONS.md)
- [Open issues](../docs/policy-engine/ISSUES.md)
- [Known limits](../docs/policy-engine/INADEQUACIES.md)
