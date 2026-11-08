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

### D13. `cast` as a subprocess, not a linked signer (2026-11-07)
- **Choice:** run `cast` through `std::process::Command` with an argument array. Use `--account` (Foundry keystore), `--from`, `--chain`, `--rpc-url` and `--json`.
- **Why:** Foundry owns keystore decryption and signing. The engine never sees a private key, and `--private-key` never appears in the process list. There is no extra signer dependency to audit.
- **Rejected:** an alloy provider plus a local signer (key material would live in this process), and `sh -c` (quoting and injection surface).
- **Also:** every call passes `--rpc-url`, because without it `cast` silently falls back to localhost.

### D14. Preflight reads the gas price before estimating (2026-11-07)
- **Choice:** chain ID → balance → gas price → 21,000-gas floor check → estimate → block → exact amount-plus-gas check.
- **Why:** an unfunded account otherwise fails inside `cast estimate` with a raw RPC error. A plain value transfer cannot use less than 21,000 gas, so the floor catches that case with a clear "insufficient funds" message. The exact check still runs on the real estimate.
- **Rejected:** parsing cast's estimate error text (it can change), and skipping the exact check after the estimate.

### D15. Approval screen: exact, pure, full addresses (2026-11-07)
- **Choice:** build the screen only from `ResolvedTx` and `Preflight`. Format wei with `input::fmt_eth` (no floats). Print both full 42-character EIP-55 addresses. Compute cap percentages with `U256`. Default the confirmation to cancel, and refuse to ask without a terminal.
- **Why:** truncated addresses invite address poisoning, floats lose wei, and the pipeline's text is the thing under review. A screen that repeats it would launder the output it is supposed to check. An approval that a pipe can answer is not a human check.
- **Rejected:** `insta` for snapshots (a new dev dependency; exact inline strings cover the three cases), truncated addresses, and printing the gas figure as an exact charge (it is an estimate and the line says so).

### D16. Anvil tests: one serialized test, keys generated at runtime (2026-11-07)
- **Choice:** a single `#[test]` in `tests/anvil.rs` runs all four scenarios. It creates a fresh keystore with `cast wallet new`, funds the address with `anvil_setBalance`, and writes a throwaway password file referenced by `ETH_PASSWORD`.
- **Why:** no key is printed or committed, no faucet or Plan A store is needed, and one test per integration binary avoids port and keystore collisions. `ETH_PASSWORD` lets cast unlock the keystore without `--private-key` or an interactive prompt.
- **Rejected:** committing an anvil dev key (even a public test key is still a private key in git), reusing the developer's default keystore, and piping the password through stdin.

### D17. Network allowlist and RPC override rules (2026-11-07)
- **Choice:** only `sepolia` (11155111) and `anvil` (31337). `POLICY_RPC_URL` overrides Sepolia only and must start with `http://` or `https://`. Unknown names and schemes are errors.
- **Why:** a typo can't reach mainnet, a non-HTTP scheme can't be handed to `cast`, and a keyed provider stays an environment variable instead of a committed URL.
- **Rejected:** accepting arbitrary network names or URL schemes. The chain-ID check would catch a wrong chain, but the allowlist makes the mistake impossible earlier.

### D18. A mined revert is not a transport error (2026-11-07)
- **Choice:** `cast send` with exit 0 and `status: 0x0` returns `Receipt { success: false }`. A missing `transactionHash`, or a non-zero exit without a receipt, returns `Err`.
- **Why:** the caller must distinguish "the chain rejected the transfer" from "we don't know whether it was broadcast". `main.rs` settles a revert, and leaves the ledger entry pending on `Err`, so an unknown outcome over-counts the weekly cap rather than under-counting it.
- **Rejected:** collapsing both cases into one error (it would hide a mined revert), and deleting the pending entry on `Err` (it could under-count a transaction that did reach the chain).

### D19. `cast send` signs with preflight's gas limit and max fee (2026-11-07)
- **Choice:** preflight sets the max fee per gas to 2 × `eth_gasPrice` and checks `balance >= amount + gasUnits × maxFee`. `send()` passes the same values as `--gas-limit` and `--gas-price` (the EIP-1559 max fee). `Preflight.gas_price_wei` now holds that max fee, and `Preflight.block` is removed (nothing read it).
- **Why:** before this, preflight checked against `eth_gasPrice` while `cast send` built its own EIP-1559 fee (about 2 × base fee + tip). A payment near the full balance passed preflight, was approved, then failed at broadcast and left a pending ledger entry. The node now checks exactly what preflight checked. `tests/anvil.rs` scenario 5 sends the most preflight allows and fails without this change.
- **Cost:** the screen shows gas and total as upper bounds ("at most"). The chain charges base fee + tip, which is lower. If the base fee more than doubles before approval, the transaction waits in the mempool instead of being underfunded.
- **Supersedes:** the fee part of D14. Changes the shared `types.rs` (`Preflight`) and `main.rs` (`cast::send(&tx, &pre, &net)`).

### D20. RPC URL goes through `ETH_RPC_URL`, not argv (2026-11-07)
- **Choice:** every `cast` call gets the URL in the `ETH_RPC_URL` environment variable instead of `--rpc-url`. Error messages show only `scheme://host[:port]`.
- **Why:** argv is visible to every user through `ps`, and the chain-ID error printed the full URL. A keyed `POLICY_RPC_URL` leaked both ways. A process's environment is readable only by the same user. cast 1.9.0 honours `ETH_RPC_URL` (the anvil test runs on a random port, so it would fail if cast fell back to localhost).
- **Limit:** `cast send` inherits stderr, so a cast error there is not redacted.
- **Supersedes:** the `--rpc-url` part of D13.

### D21. A non-zero `cast send` exit is never success (2026-11-07)
- **Choice:** if `cast send` exits non-zero, `send()` returns `Err` even when stdout parses as a receipt. The error names the transaction hash.
- **Why:** returning `Ok` dropped cast's error and settled the entry as sent. `Err` leaves the entry pending, which counts toward the weekly cap the same as sent.
- **Refines:** D18.

### D22. Approval needs stdout as a terminal too (2026-11-07)
- **Choice:** `confirm()` refuses unless both stdin and stdout are terminals.
- **Why:** the screen is printed to stdout. With `run ... > log` the prompt still appeared and could be answered without seeing the addresses, amount or caps.
- **Refines:** D15.

### D23. Anvil test runs with a throwaway `HOME` (2026-11-07)
- **Choice:** `tests/anvil.rs` sets `HOME` to a fresh `0700` temp directory, so `cast wallet new` and `--account` use `<tmp>/.foundry/keystores`. The password file lives there too, and the whole directory is removed on drop.
- **Why:** keystores were written to the developer's real `~/.foundry/keystores`, and a killed test left them there next to a plaintext password file in `/tmp`.
- **Refines:** D16.

### D24. Prompt context goes to stderr (2026-11-07)
- **Choice:** every message that explains an upcoming prompt goes to stderr with `eprintln!`. That covers the over-cap warning, "isn't in your payee list", the "already saved as" cap-dodge warning, the password setup and length hints, "no policy password is set", and the "needs the policy password" notices in `admin.rs`. Results and listings (`Saved ...`, `payee list`, `Removed ...`, `Cancelled.`) stay on stdout.
- **Why:** dialoguer draws its prompts on stderr. With stdout redirected, the over-cap warning went into the file while the "Go over the cap?" menu still appeared, so the user was asked for the password without seeing which cap or by how much. `password::require_terminal` already requires stderr to be a terminal, so the warning now always shows next to the menu.
- **Refines:** D22, which covers the same problem for the approval screen.

### D25. `payee` classification, completed (2026-11-07)
- **Choice:** D5 as written covers only the address case. In full: a `payee` value whose first two characters are `0x` in any case (`0x` or `0X`) is an address and must be valid. Anything else is a name and must pass the name rules (D9, D12). There is no fallback from one to the other.
- **Why:** the parser (`input::payee`) has accepted `0X` since `a3472ba`, but D5 and the input contract only said `0x`, and D5 never stated the name case. `0X…` still has to be a full valid address, so this loosens nothing.
- **Where the contract lives:** `ARCHITECTURE.md#input-contract` is the only full statement of the `output.json` format. D5 and this entry record the choice, not the format.
- **Completes:** D5.

### D26. The pipeline output format moves to `docs/PIPELINE-OUTPUT.md`, and new formats are identified by `intent` (2026-11-07)
- **Choice:** the full `output.json` format moves from `ARCHITECTURE.md#input-contract` to `docs/PIPELINE-OUTPUT.md`, which both components use. The ARCHITECTURE section now only links to it. For more than one format, the proposed direction is a required `intent` field with a strict shape per intent, a per-intent `version` only after its first breaking change, and shared `contracts/` example and schema files that both test suites run.
- **Why:** the pipeline (Python) and the engine (Rust) both depend on the format, and it is about to grow (`recurring`). It belongs to neither component's doc folder. `intent` was chosen over a numeric contract or output ID because it is readable, maps to one Cedar action per intent, and a wrong tag fails against the strict shape instead of silently picking another flow.
- **Status:** the `intent` scheme is Proposed. The engine still rejects an `intent` field (`deny_unknown_fields`). Implementation is tracked as I9.
- **Rejected:** a numeric contract ID (mixes "what" with "which version", and is easy for an LLM to emit wrongly); treating a missing `intent` as `pay` (a malformed request would run as a one-off payment).
- **Supersedes:** the "Where the contract lives" part of D25.

### D27. The rest of the `output.json` format, recorded (2026-11-08)
- **Choice:** the format rules that `input.rs` enforces and `PIPELINE-OUTPUT.md` states, but no entry recorded until now:
  - **Addresses:** `0x` plus exactly 40 hex characters. Mixed case must be a valid EIP-55 checksum; all lowercase is accepted without one.
  - **`amount`:** a JSON string of plain decimal ETH: digits with an optional `.`, no sign or exponent, at most 18 decimals, more than zero. A JSON number is rejected.
  - **Unknown fields are rejected** (`#[serde(deny_unknown_fields)]`), and all three fields are required.
  - **One JSON object per file.** Arrays and trailing data are rejected.
  - **Whitespace** around each value is trimmed before it is checked.
- **Why:** a JSON number goes through a float in many parsers and can lose wei; 18 decimals is wei precision. A mixed-case address carries a checksum, so a typo in it is caught; many tools print addresses all lowercase, which carries none, so those rely on the full address shown on the approval screen (D9, D15). An unknown field would otherwise be dropped silently, so an extra or misnamed field from the LLM would go unnoticed.
- **D12 covers payer names too:** `input::name` checks both `payer` and `payee` names, so the 1–32 character limit applies to wallet names as well.
- **Refines:** D12.

### D28. Example outputs move to `pipeline-outputs/`; `pay` and `recurring` take parallel lists (2026-11-08)
- **Choice:** every example pipeline output lives in `pipeline-outputs/`. `output.json` moves there from the repo root and stays the Live single-payee example the engine runs. Proposed shapes go in `valid/` and `invalid/`. This picks the folder name that `PIPELINE-OUTPUT.md` section 5 left open between `contracts/` and `pipeline-output/`.
- **Choice:** the proposed `pay` and `recurring` intents take `payees` as a list, and every field that belongs to one payee is a list of the same length, matched by index (`PIPELINE-OUTPUT.md` 2.4). Paying several targets is `pay` with more than one element, not its own intent. `payer` stays a single name.
- **Choice:** `recurring` adds `starts` (`YYYY-MM-DD`), `every` (`day`, `week` or `month`) and `counts` (integer, at least 1), one per payee, so each payee can have its own schedule. A count was picked over an end date so the number of payments is always bounded.
- **Rejected:** a list of `{payee, amount, ...}` objects. The cost of parallel lists is that a misaligned order of the same length still parses, so the approval screen has to show each payee with its own amount and schedule. Lists of different lengths and duplicate payees are rejected.
- **Status:** format only, Proposed. The engine still runs only the Live single-payee shape. Implementation and the open questions (maximum lengths and counts, time zone, month ends, caps for future payments, partial failure) are I10.
- **Refines:** D26.

### D29. Pipeline output is handed off through an engine-owned spool directory (2026-11-08)
- **Choice:** a dedicated `policy-engine` OS user owns the store, the keystores and a spool directory. The pipeline's user is in a `pe-submit` group that can only create files in `inbox/` (mode `1730`). The pipeline writes `.<uuid>.tmp`, fsyncs, then renames it to `<uuid>.json`. The engine stays an on-demand CLI: `policy-engine next` takes the store lock, picks the oldest inbox file, checks it is a regular file owned by a `pe-submit` user with one link and at most 4 KiB, copies the bytes into its own `processing/` and unlinks the original, refuses a SHA-256 already in the ledger, then runs the existing flow from the in-memory bytes and files the copy under `done/` or `rejected/`. Linux, macOS and WSL (Linux filesystem) only. Full design: [PLAN-f0103_output-decision.md](PLAN-f0103_output-decision.md).
- **Why:** anything running as the same user can edit the user's files (INADEQUACIES #1), so only a separate OS user stops a compromised pipeline from changing a request, the caps or the keystore. Rename within a directory is atomic, so the engine never sees a half-written file without trusting the pipeline to honour a lock; claiming by copy means a descriptor the pipeline kept open can't change the claimed request. The approval screen and password need a terminal (D15, D22), so a background service would need a second approval client; on-demand keeps the approval model unchanged.
- **Rejected:** a background daemon with polling or inotify (no terminal for approval; inotify misses Windows-side writes under WSL); a Unix socket (needs a daemon); a lock shared with the pipeline (an untrusted writer can ignore it); a shared SQLite queue (the pipeline would have write access to queued rows); HMAC or encryption with a key the pipeline holds (doesn't defend against the pipeline); claiming by rename (the pipeline still owns the inode).
- **Status:** decided, not implemented. Tracked as I11. Adds a subcommand to the shared `main.rs`.

### D30. The engine reads `intent`; `pay` is Live with lists, `recurring` is parsed only (2026-11-08)
- **Choice:** `input::parse` reads only `intent`, then parses the whole file with that intent's `deny_unknown_fields` struct (`input/pay.rs`, `input/recurring.rs`), as `PIPELINE-OUTPUT.md` 4.2 describes. A missing or unknown intent is rejected. `types::Request` is now an enum (`Pay`, `Recurring`). The intent-less `{payer, payee, amount}` shape is retired and rejected; `pipeline-outputs/output.json` is removed and the README runs `valid/pay.json`.
- **Choice (I10, `pay`):** at most 10 payees per file (`input::MAX_PAYEES`), provisional. Duplicates are rejected twice: at parse time (same name after normalising, or same address) and after resolution (a name and its address, or a new name typed as a saved address). Each payment gets its own `ResolvedTx`, Cedar check and ledger entry, so per-payee caps and the rolling weekly total work unchanged. Every over-cap payment is warned about first, then one password covers them all. Preflight also checks that the balance covers all payments plus all max gas together. One approval screen lists every payee next to its own amount and cap usage. Sends run in file order, one at a time; the first failure (error or revert) stops the run, later payments are not sent, earlier ones stay sent.
- **Why:** sequential sends reuse the existing single-payment path (`cast::send`, write-ahead ledger) with no new signing code. Stopping on the first failure is the smallest behaviour the user can predict from the screen. A batch contract would make the batch atomic but needs a deployed contract (f020201).
- **Rejected:** treating a file without `intent` as `pay` (D26); one password prompt per over-cap payee (asks repeatedly for one approval); continuing after a failed send (the user approved a set, not each payment separately).
- **Still open (I10):** everything about running `recurring`; whether 10 is the right maximum.
- **Implements:** D26 and D28 for the engine.

### D41. `recurring` carries a per-payment cap for each payee (2026-11-08)
- **Numbering:** first written as D31 on `f0202_recurringpolicy` (579ac73) and renumbered D41, because `f020202_BatchAndSend` already uses D31-D40.
- **Choice:** `recurring` gets a required parallel list `caps`: `caps[i]` is the most any single deduction for `payees[i]` may ever be. It follows the `amount` rules (decimal ETH string, more than zero, at most 18 decimals). The engine rejects the whole file when `amounts[i]` is above `caps[i]`; equal is allowed. Parsed into `RecurringPayment::cap_wei`.
- **Why:** a recurring plan deducts without a fresh approval for each payment, so the user needs a per-plan bound on what one deduction can take, stated up front. The RecurringPayments contract (f020201) only has a global per-token `maxAmount` set by its owner, with nothing per plan. A per-payment cap still bounds a plan whose amount later changes (a bill), which a fixed `amounts[i]` alone does not.
- **Rejected:** a total cap per payee over the whole schedule (`amounts[i] × counts[i]` already bounds the total for a fixed amount); one cap for the whole file (does not bound any one payee); an optional cap with a default (PIPELINE-OUTPUT 2.1 rule 6).
- **Open (I10):** how the cap is enforced once recurring runs, for example as a per-plan limit in the contract, and whether it is shown on the approval screen next to each payee's schedule.
- **Refines:** D28.

