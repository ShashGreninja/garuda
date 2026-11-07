# Policy Engine: Decisions

Newest at the bottom. One entry per decision: what we chose and why.

### D1. Rust + Cedar + cast (2026-11-07)
- **Rust:** Cedar's reference implementation is in Rust, and `alloy-primitives` gives us `U256` and EIP-55 addresses.
- **Cedar:** keeps the rules separate, auditable and schema-validated, and leaves room for richer rules later. For today's two caps alone, a plain `if` would be enough.
- **`cast`:** handles keystore signing, so our code never touches a key.
- **Rejected:** OPA/Rego through `regorus` (more expressive than we need, and Cedar's default-deny fits a wallet better); TypeScript with Cedar WASM (a heavier runtime for something that holds signing authority).
- **Pins:** `cedar-policy` 4.14.1, `alloy-primitives` 1.7.3, `dialoguer` 0.12.0.

### D2. Cedar guardrails (2026-11-07)
Cedar's `Long` is a signed 64-bit integer, which overflows at about 9.22 ETH in wei, and a policy that errors is ignored ([docs](https://docs.cedarpolicy.com/policies/syntax-datatypes.html)). So:
- Exact maths stays in Rust.
- Cedar gets gwei, with amounts rounded up and caps rounded down.
- The policy is a conditional `permit` only, with no `forbid`, so an error falls through to default-deny.
- Any diagnostic error counts as a denial.

### D3. Policy compiled in (2026-11-07)
The `.cedar` files are embedded with `include_str!`. A process that can write to disk can't swap out the rules without a rebuild.

### D4. Sepolia via publicnode (2026-11-07)
- **Choice:** Sepolia, which ethereum.org recommends for app developers.
- **Why publicnode:** `https://ethereum-sepolia-rpc.publicnode.com` returned chain ID 11155111 and a current head when tested. `sepolia.drpc.org` refused Sepolia on its free plan.
- **Override:** set `POLICY_RPC_URL`, for example to a keyed provider for demos.
- **If Sepolia goes away:** switching to Hoodi (560048) is a config change.

### D5. One `payee` field, classified by value (2026-11-07)
The pipeline writes either a name or an address into `payee`:
- **Starts with `0x`:** treated as an address, and it must be valid. A malformed address is rejected rather than read as a name, so a truncated address can't turn into a lookup.
- **`payer`:** always a wallet name.

### D6. Caps: per transaction plus rolling 7 days, overridable with a password (2026-11-07)
- **The rule:** going over a cap shows a warning, then asks for the policy password or offers to cancel.
- **What it stops:** a bad extraction slipping through on a reflexive "y".
- **What the user keeps:** the ability to go over a cap on purpose.

### D7. Policy password handling (2026-11-07)
- **Storage:** an Argon2id PHC hash, separate from the keystore password.
- **Entry:** terminal only, so the pipeline and scripts can't supply it.
- **Scope:** covers one transaction.
- **What it also protects:** any change that loosens policy, since otherwise a cap could be bypassed by editing it.
- **If forgotten:** unrecoverable by design.

### D8. Write-ahead spend ledger (2026-11-07)
- **When it's written:** a ledger entry is written as `pending` before broadcast.
- **What counts:** pending entries count toward the weekly cap, so a crash or RPC error over-counts spend rather than under-counting it.
- **What's excluded:** only a mined-but-reverted transaction stops counting.

### D9. Name/address hygiene (2026-11-07)
- **Names:** ASCII `[a-z0-9 _-]`, case-insensitive, never fuzzy-matched. This rules out lookalike characters.
- **Addresses:** shown in full on the approval screen. Truncated addresses invite address poisoning.
- **Lookup by address:** a payee typed by address still gets its saved caps.

### D10. Branch split around a frozen contract (2026-11-07)
- **Frozen first:** `types.rs`, `lib.rs` and `main.rs` were committed on `f0102` before the split.
- **Ownership:** f010201 owns the policy core and f010202 owns execution and approval, so each file has one owner.

### D11. `cast` as a subprocess, not a linked signer (2026-11-07)
- **Choice:** run `cast` through `std::process::Command` with an argument array. Use `--account` (Foundry keystore), `--from`, `--chain`, `--rpc-url` and `--json`.
- **Why:** Foundry owns keystore decryption and signing. The engine never sees a private key, and `--private-key` never appears in the process list. There is no extra signer dependency to audit.
- **Rejected:** an alloy provider plus a local signer (key material would live in this process), and `sh -c` (quoting and injection surface).
- **Also:** every call passes `--rpc-url`, because without it `cast` silently falls back to localhost.

### D12. Preflight reads the gas price before estimating (2026-11-07)
- **Choice:** chain ID → balance → gas price → 21,000-gas floor check → estimate → block → exact amount-plus-gas check.
- **Why:** an unfunded account otherwise fails inside `cast estimate` with a raw RPC error. A plain value transfer cannot use less than 21,000 gas, so the floor catches that case with a clear "insufficient funds" message. The exact check still runs on the real estimate.
- **Rejected:** parsing cast's estimate error text (it can change), and skipping the exact check after the estimate.

### D13. Approval screen: exact, pure, full addresses (2026-11-07)
- **Choice:** build the screen only from `ResolvedTx` and `Preflight`. Format wei with `input::fmt_eth` (no floats). Print both full 42-character EIP-55 addresses. Compute cap percentages with `U256`. Default the confirmation to cancel, and refuse to ask without a terminal.
- **Why:** truncated addresses invite address poisoning, floats lose wei, and the pipeline's text is the thing under review. A screen that repeats it would launder the output it is supposed to check. An approval that a pipe can answer is not a human check.
- **Rejected:** `insta` for snapshots (a new dev dependency; exact inline strings cover the three cases), truncated addresses, and printing the gas figure as an exact charge (it is an estimate and the line says so).

### D14. Anvil tests: one serialized test, keys generated at runtime (2026-11-07)
- **Choice:** a single `#[test]` in `tests/anvil.rs` runs all four scenarios. It creates a fresh keystore with `cast wallet new`, funds the address with `anvil_setBalance`, and writes a throwaway password file referenced by `ETH_PASSWORD`.
- **Why:** no key is printed or committed, no faucet or Plan A store is needed, and one test per integration binary avoids port and keystore collisions. `ETH_PASSWORD` lets cast unlock the keystore without `--private-key` or an interactive prompt.
- **Rejected:** committing an anvil dev key (even a public test key is still a private key in git), reusing the developer's default keystore, and piping the password through stdin.

### D15. Network allowlist and RPC override rules (2026-11-07)
- **Choice:** only `sepolia` (11155111) and `anvil` (31337). `POLICY_RPC_URL` overrides Sepolia only and must start with `http://` or `https://`. Unknown names and schemes are errors.
- **Why:** a typo can't reach mainnet, a non-HTTP scheme can't be handed to `cast`, and a keyed provider stays an environment variable instead of a committed URL.
- **Rejected:** accepting arbitrary network names or URL schemes. The chain-ID check would catch a wrong chain, but the allowlist makes the mistake impossible earlier.

### D16. A mined revert is not a transport error (2026-11-07)
- **Choice:** `cast send` with exit 0 and `status: 0x0` returns `Receipt { success: false }`. A missing `transactionHash`, or a non-zero exit without a receipt, returns `Err`.
- **Why:** the caller must distinguish "the chain rejected the transfer" from "we don't know whether it was broadcast". `main.rs` settles a revert, and leaves the ledger entry pending on `Err`, so an unknown outcome over-counts the weekly cap rather than under-counting it.
- **Rejected:** collapsing both cases into one error (it would hide a mined revert), and deleting the pending entry on `Err` (it could under-count a transaction that did reach the chain).

### D11. Cedar errors stop the run (2026-11-07)
- **Choice:** any Cedar diagnostic error makes `policy::allows` return an error, so the run stops. It doesn't return a plain "deny".
- **Why:** a plain deny would send the user into the over-cap password flow, and with `passwordVerified` set, the `||` short-circuit could then allow a transaction whose cap check had errored.

### D12. Payee names: 32-character limit (2026-11-07)
- **Choice:** payee names are 1–32 characters, on top of D9's charset rules.
- **Why:** they're displayed in fixed-width lists and on the approval screen. Anything longer is more likely an extraction mistake than a real name.
