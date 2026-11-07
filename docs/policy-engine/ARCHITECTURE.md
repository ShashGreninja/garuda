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
  → cast::preflight        chain-id check, balance, gas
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
| `cast.rs` | f010202 | Network config, preflight, `cast send`, receipt |
| `approval.rs` | f010202 | Approval screen |
| `tests/`, `policy-engine/README.md` | f010202 | anvil integration tests and setup guide |

Plans: [PLAN-f010201.md](PLAN-f010201.md), [PLAN-f010202.md](PLAN-f010202.md).

## Input contract

```json
{ "payer": "savings", "payee": "alice",     "amount": "1.0" }
{ "payer": "savings", "payee": "0xAbC...", "amount": "1.0" }
```

- `payer`: a wallet name from the payer list.
- `amount`: a decimal ETH string, more than zero, with at most 18 decimals.
- Unknown fields are rejected.
- `payee` holds a name or an address:
  - **Starts with `0x`:** an address. It must be exactly 40 hex characters and either valid EIP-55 or all lowercase. A malformed value is **rejected**, never treated as a name.
  - **Otherwise:** a name, matching `[a-z0-9 _-]` once trimmed. Names are compared case-insensitively and never fuzzy-matched. ENS names such as `alice.eth` are rejected.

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

## Cedar

```cedar
permit(principal, action == Action::"send", resource)
when {
  context.passwordVerified ||
  ((!(resource has txCapGwei)     || context.amountGwei    <= resource.txCapGwei) &&
   (!(resource has weeklyCapGwei) || context.weekTotalGwei <= resource.weeklyCapGwei))
};
```

- **Numbers:** exact arithmetic happens in Rust as `U256`. Cedar gets gwei as `Long`, with amounts rounded **up** and caps rounded **down**.
- **Fail-closed:** the policy is a conditional `permit` only, so default-deny catches anything else. Any Cedar evaluation error is treated as a denial.
- **Tamper-resistance:** the policy and schema are compiled in with `include_str!` and strictly validated at startup.

## Store and ledger

`$XDG_CONFIG_HOME/policy-engine/store.json` (`--store` overrides it). It is never committed.

- **On disk:** `0600` permissions, atomic writes (temp file then rename), and an exclusive lock held for the whole run.
- **Payers:** `{name, address, keystore account}`. No private keys are stored.
- **Payees:** `{name, address, txCapWei?, weeklyCapWei?}`.
- **`neverAsk`:** a list of normalised names and addresses.
- **Ledger entries:** `{id, chainId, payee, wei, timestamp, status: pending|sent|reverted, txHash?, overridden}`. Pending and sent entries count toward the weekly cap; reverted entries don't.

## How RPC works

`cast` talks to a node's HTTP JSON-RPC endpoint. **Signing happens locally** with the Foundry keystore (`--account`), so the provider only sees the signed transaction.

| Step | cast | RPC |
|---|---|---|
| Network check | `cast chain-id` | `eth_chainId` |
| Balance | `cast balance` | `eth_getBalance` |
| Gas | `cast estimate`, `cast gas-price` | `eth_estimateGas`, `eth_gasPrice` |
| Send | `cast send` | `eth_getTransactionCount`, `eth_sendRawTransaction`, `eth_getTransactionReceipt` |

| Network | Chain ID | RPC |
|---|---|---|
| `sepolia` (default) | 11155111 | `https://ethereum-sepolia-rpc.publicnode.com`, overridden by `POLICY_RPC_URL` |
| `anvil` | 31337 | `http://127.0.0.1:8545` |

- The RPC URL is **always passed** with `--rpc-url`. Without it, `cast` falls back to localhost.
- The chain ID is checked before every send.
- Any other network name is an error, so mainnet can't be reached.
- A provider can lie about what it reads back (balance, gas) and sees our IP, but it can't alter a signed transaction. The chain ID is part of the signature, which blocks replay on other networks.
