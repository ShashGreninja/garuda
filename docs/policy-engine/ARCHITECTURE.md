# Policy Engine: Architecture

The extraction pipeline (out of scope) writes `output.json`. An LLM shaped that data, so the engine treats it as untrusted. The engine resolves names to addresses, applies the user's rules, shows a human exactly what will happen, and only then sends through `cast` on a testnet.

## Flow

```
output.json
  → input::load            parse, classify payee, ETH string → wei
  → resolve::resolve       payer name → wallet; payee name/address → saved payee or prompt
  → policy::allows(false)  Cedar: within per-tx and weekly caps?
      no → prompt::over_cap_warning → password::authorize_override
           → policy::allows(true)    or cancel
  → cast::preflight        chain-id, balance, gas price and estimate
  → approval::render + confirm
  → store.reserve          ledger entry written as pending
  → cast::send
  → store.settle           sent / reverted (unknown outcome stays pending)
```

The wiring lives in `policy-engine/engine/src/main.rs`. It's shared, so agree changes before editing it.

## Modules and owners

| Module | Branch | Job |
|---|---|---|
| `types.rs`, `main.rs`, `lib.rs` | shared | Contract and wiring. Change only after agreeing. |
| `input.rs` | f010201 | Strict parsing of `output.json` |
| `store.rs` | f010201 | `store.json`: payers, payees, never-ask list, ledger, password hash, lock |
| `resolve.rs` | f010201 | Name/address resolution plus add-payee prompts |
| `caps.rs` | f010201 | Cap breaches and gwei rounding |
| `password.rs` | f010201 | Argon2id policy password |
| `policy.rs`, `policy-engine/policy/` | f010201 | Cedar schema, policy, fail-closed evaluation |
| `prompt.rs`, `admin.rs` | f010201 | Menus and the `payer` / `payee` / `password` subcommands |
| `cast.rs` | f010202 | Network allowlist, preflight checks, `cast send`, receipt parsing |
| `approval.rs` | f010202 | Pure approval screen and `[y]/[n]` confirmation |
| `tests/`, `policy-engine/README.md` | f010202 | Snapshot and anvil tests, setup guide |

Plans: [PLAN-f010201.md](PLAN-f010201.md), [PLAN-f010202.md](PLAN-f010202.md), [PLAN-f0103_output-decision.md](PLAN-f0103_output-decision.md) (pipeline → engine handoff, decided in D28, not implemented).

## Input contract

```json
{ "payer": "savings", "payee": "alice",     "amount": "1.0" }
{ "payer": "savings", "payee": "0xAbC...", "amount": "1.0" }
```

- `payer`: a wallet name from the payer list.
- `amount`: a decimal ETH string, more than zero, with at most 18 decimals.
- Unknown fields are rejected.
- `payee` holds a name or an address:
  - **Starts with `0x` or `0X`:** an address. It must be exactly 40 hex characters and either valid EIP-55 or all lowercase. A malformed value is **rejected**, never treated as a name.
  - **Otherwise:** a name, 1 to 32 characters matching `[a-z0-9 _-]` once trimmed. Names are compared case-insensitively and never fuzzy-matched. ENS names such as `alice.eth` are rejected.

## Shared types (`src/types.rs`)

`Request` comes out of parsing. `ResolvedTx` is the fully resolved transaction, and it's the only thing `cast.rs` and `approval.rs` see. `CapBreach` records which cap was exceeded and by how much. `Network`, `Preflight` and `Receipt` are the chain-facing types. See the file for the fields.

## Resolution rules

| Situation | Behaviour |
|---|---|
| Payer name unknown | Stop with an error. Wallets are only added with `payer add`. |
| Known payee name | Use the stored address and caps. |
| Unknown payee name | Ask for the address, then offer `[Add] [Not now] [Never ask again]`. Add takes optional per-transaction and weekly caps. |
| Known address | Show its name and apply its caps. |
| Unknown address | Offer `[Add] [Not now] [Never ask again]`. Add requires a name; caps are optional. |
| Typed address already belongs to another payee | Use that payee's caps and warn about the name mismatch. |
| Never-asked or one-off payee | No add prompt. The approval screen warns that no cap applies. |

Each name maps to one address, and each address to one name.

## Caps and the policy password

- **Caps:** both are optional per payee, in wei, and apply across all of the user's wallets. The **per-transaction** cap limits this payment's value; gas isn't counted. The **weekly** cap limits the rolling 7-day total on this chain, including this payment.
- **Over a cap:** the engine shows a warning, then offers `[Enter policy password]` or `[Cancel]`. Three wrong tries cancel the transaction.
- **Password storage and entry:** only an Argon2id PHC hash is stored. The password is read without echo from a terminal only, with no flag, env var or pipe path. It is held in `Zeroizing<String>`.
- **What needs the password:** overriding a cap, raising or removing a cap, removing a payee or changing its address, and changing the password.
- **What doesn't:** adding a payee, adding a first cap, or lowering a cap.
- **Setup:** the first cap set triggers password creation. The override flow can never create a password.
- **Rules:** at least 8 characters, typed twice when created.

## Admin commands

| Command | Password needed |
|---|---|
| `payer add <name> <address> <keystore-account>`, `payer list` | No |
| `payee add <name> <address> [--tx-cap ETH] [--weekly-cap ETH]`, `payee list` | No (creates one if this is the first cap) |
| `payee set-cap <name>` (interactive: asks for the per-tx cap, then the weekly cap; for each, Enter keeps it, an ETH amount sets it, `none` removes it) | Only when raising or removing a cap |
| `payee remove <name>` | Only if the payee has a cap |
| `password set`, `password change` | `change` needs the old one |

## Cedar

Files: `policy-engine/policy/schema.cedarschema`, `policy-engine/policy/policy.cedar`.

```cedar
permit (principal, action == Action::"send", resource)
when {
  context.passwordVerified ||
  ((if resource has txCapGwei then context.amountGwei <= resource.txCapGwei else true) &&
   (if resource has weeklyCapGwei then context.weekTotalGwei <= resource.weeklyCapGwei else true))
};
```

- **Entities:** `Wallet` (payer) and `Payee` (recipient), both keyed by lowercase address. Caps are optional `Payee` attributes; a one-off payee has none.
- **Numbers:** exact arithmetic happens in Rust as `U256`. Cedar gets gwei as `Long`, with amounts rounded **up** and caps rounded **down** (caps above `i64::MAX` gwei clamp down). An amount too large for `Long` stops the run.
- **Fail-closed:** the policy is a conditional `permit` only, so default-deny catches anything else. Any Cedar evaluation error stops the run with an error, so it can never become an allow.
- **`if ... then ... else true`:** strict validation rejects `!(resource has x) || resource.x ...` because it can't prove the access safe.
- **Tamper-resistance:** the policy and schema are compiled in with `include_str!` and strictly validated on every evaluation.

## Execution and approval (`f010202`)

`cast.rs` and `approval.rs` only see a `ResolvedTx`. The screen is built from resolved data and preflight numbers, never from pipeline text.

### Preflight

Order matters:

| Step | Check |
|---|---|
| 1 | `cast chain-id` equals the configured chain ID |
| 2 | Read the payer's balance |
| 3 | Read `eth_gasPrice`; the max fee is twice that. Reject `balance < amount + 21,000 × maxFee` |
| 4 | `cast estimate` the payee with the payment value |
| 5 | Reject `balance < amount + gasUnits × maxFee` |

Step 3 exists because `cast estimate` fails with a raw RPC error when the account cannot cover the value and gas. A plain value transfer cannot use less than 21,000 gas, so the floor is safe. Step 5 uses the real estimate.

`send()` signs with exactly `gasUnits` as the gas limit and `maxFee` as the EIP-1559 max fee, so the node's balance check is the one preflight did (D19). `Preflight.gas_price_wei` holds the max fee.

### Approval screen

`render()` is pure. It prints:

- one sentence naming the payer, payee, amount and network;
- both full 42-character EIP-55 addresses, never truncated;
- the balance before, the payment, and the balance after gas;
- gas and total cost as upper bounds ("at most": units × max fee), and the balance after as a lower bound;
- known-payee or one-off status, with "no cap applies" for one-off payees;
- per-transaction and weekly cap usage as a percentage, with a warning at 80% and a cross above 100% (rounded up when over, so a breach never reads as 100%);
- a loud line when a cap was overridden with the policy password;
- the testnet notice, including the chain ID.

`confirm()` uses `dialoguer::Confirm`, defaults to cancel, and requires stdin and stdout to be terminals, since the screen is printed to stdout. A non-interactive or redirected run fails before signing.

### Send and receipt

`send()` runs `cast send` with `--account`, `--from`, `--chain`, `--gas-limit`, `--gas-price` (max fee) and `--json`, and the RPC URL in `ETH_RPC_URL`. It never passes `--private-key`. Stdin and stderr are inherited so cast can prompt for the keystore password; stdout is parsed.

- `status: 0x1` sets `Receipt.success = true`.
- `status: 0x0` sets `Receipt.success = false`; the transaction was mined and reverted.
- A missing `transactionHash`, or any non-zero exit, returns `Err` (naming the hash if cast printed one). `main.rs` leaves the ledger entry pending, which over-counts the weekly cap.

`cast` 1.9.0 refuses a `--from` that does not match the `--account` keystore. `tests/anvil.rs` asserts that refusal; see [ISSUES.md](ISSUES.md) I3.

### Tests

- `tests/render.rs`: exact snapshots for a known payee within caps, a one-off payee, and a password override. Every snapshot asserts that both full addresses appear.
- `tests/anvil.rs`: one serialized test that starts anvil, points `HOME` at a throwaway directory, creates a keystore there with `cast wallet new`, funds it with `anvil_setBalance`, and checks a successful transfer (including the exact balance change from the receipt), a chain-ID mismatch, insufficient funds, a mismatched `--from`, and sending the most preflight allows.

## Store and ledger

`$XDG_CONFIG_HOME/policy-engine/store.json` (falls back to `~/.config`; `--store` overrides it). It is never committed.

- **On disk:** the directory is `0700` and the files are `0600`. Writes are atomic (`store.tmp` then rename). An exclusive lock on the sibling `store.lock` is held for the whole run, because locking `store.json` itself would be lost on rename. A second run fails straight away instead of waiting.
- **Payers:** `{name, address, keystore account}`. No private keys are stored. The keystore account must be a plain file name (`a-z 0-9 . _ -`, not starting with `.`) because it's passed to `cast --account`.
- **Payees:** `{name, address, txCapWei?, weeklyCapWei?}`.
- **`neverAsk`:** a list of normalised names and addresses.
- **Ledger entries:** `{id, chainId, payee, wei, timestamp, status: pending|sent|reverted, txHash?, overridden}`. Pending and sent entries count toward the weekly cap; reverted entries don't.

## How RPC works

`cast` talks to a node's HTTP JSON-RPC endpoint. **Signing happens locally** with the Foundry keystore (`--account`), so the provider only sees the signed transaction.

| Step | cast | RPC |
|---|---|---|
| Network check | `cast chain-id` | `eth_chainId` |
| Balance | `cast balance` | `eth_getBalance` |
| Gas price | `cast gas-price` | `eth_gasPrice` |
| Gas estimate | `cast estimate` | `eth_estimateGas` |
| Send | `cast send` | `eth_getTransactionCount`, `eth_sendRawTransaction`, `eth_getTransactionReceipt` |

| Network | Chain ID | RPC |
|---|---|---|
| `sepolia` (default) | 11155111 | `https://ethereum-sepolia-rpc.publicnode.com`, overridden by `POLICY_RPC_URL` |
| `anvil` | 31337 | `http://127.0.0.1:8545` |

- `network()` accepts `sepolia` and `anvil`, case-insensitively. Any other name is an error, so mainnet can't be reached.
- `POLICY_RPC_URL` overrides Sepolia only. It must start with `http://` or `https://`; an empty value counts as unset. Anvil stays on localhost.
- The RPC URL is **always passed**, in the `ETH_RPC_URL` environment variable rather than `--rpc-url`, so a keyed URL stays out of `ps`. Without it, `cast` falls back to localhost. Errors show only `scheme://host[:port]`.
- The chain ID is checked before every send and passed to `cast send` with `--chain`, so the signature is pinned to that chain.
- Addresses go to `cast` as full checksummed `0x` strings and values as integer wei. `cast` never resolves a name or parses a float here.
- `cast` runs through `std::process::Command` with an argument array, never through a shell. It must be on `PATH`.
- A provider can lie about what it reads back (balance, gas) and sees our IP, but it can't alter a signed transaction. The chain ID is part of the signature, which blocks replay on other networks.
