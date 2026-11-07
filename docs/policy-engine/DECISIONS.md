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

### D11. Cedar errors stop the run (2026-11-07)
- **Choice:** any Cedar diagnostic error makes `policy::allows` return an error, so the run stops. It doesn't return a plain "deny".
- **Why:** a plain deny would send the user into the over-cap password flow, and with `passwordVerified` set, the `||` short-circuit could then allow a transaction whose cap check had errored.

### D12. Payee names: 32-character limit (2026-11-07)
- **Choice:** payee names are 1–32 characters, on top of D9's charset rules.
- **Why:** they're displayed in fixed-width lists and on the approval screen. Anything longer is more likely an extraction mistake than a real name.
