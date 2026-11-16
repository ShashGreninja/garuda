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

### D31. `recurring` carries a per-payment cap for each payee (2026-11-08)
- **Choice:** `recurring` gets a required parallel list `caps`: `caps[i]` is the most any single deduction for `payees[i]` may ever be. It follows the `amount` rules (decimal ETH string, more than zero, at most 18 decimals). The engine rejects the whole file when `amounts[i]` is above `caps[i]`; equal is allowed. Parsed into `RecurringPayment::cap_wei`.
- **Why:** a recurring plan deducts without a fresh approval for each payment, so the user needs a per-plan bound on what one deduction can take, stated up front. The RecurringPayments contract (f020201) only has a global per-token `maxAmount` set by its owner, with nothing per plan. A per-payment cap still bounds a plan whose amount later changes (a bill), which a fixed `amounts[i]` alone does not.
- **Rejected:** a total cap per payee over the whole schedule (`amounts[i] × counts[i]` already bounds the total for a fixed amount); one cap for the whole file (does not bound any one payee); an optional cap with a default (PIPELINE-OUTPUT 2.1 rule 6).
- **Open (I10):** how the cap is enforced once recurring runs, for example as a per-plan limit in the contract, and whether it is shown on the approval screen next to each payee's schedule.
- **Refines:** D28.

### D32. Batch only when it beats the cheaper of two baselines (2026-11-08)
- **Numbering:** this branch's decisions were written as D26-D35 and renumbered as the base gained D26-D31; they are now D32-D42.
- **Choice:** over the whole schedule, price four ways: separate transfers, one `RecurringPayment` contract per mandate, a BatchPayer contract, and an EIP-7702 delegated account. Batching is recommended only if a batching method beats the cheaper of the first two.
- **Why:** comparing only against one-contract-per-mandate would recommend batching when separate transfers are cheaper. Measured on both osaka and the Sepolia fork, one contract per mandate is always the most expensive (deploy per mandate, a storage write per `pay()`), so in practice the baseline is separate transfers. It is still computed, in case a fork changes that.
- **Rejected:** a single fixed threshold ("batch from N mandates"). Break-even depends on mandates per day, the number of days, setup already paid, new accounts and the chain's gas rules. The plan prints rules of thumb, but decides on the full schedule.

### D33. Gas is measured on a fork of the target chain, not hardcoded (2026-11-08)
- **Choice:** `calibrate` measures every cost from receipts on `anvil --fork-url <target>` with a throwaway keystore, and saves a `GasProfile` per chain. It is re-measured after 30 days or with `--recalibrate`; the block gas limit is re-read on every use.
- **Why:** Sepolia runs Glamsterdam (since 2026-10-06), mainnet runs Fusaka, and the repricing EIPs (8037, 8038, 2780) were still changing in November 2026. On Sepolia, deploying BatchPayer costs 6.6× what it does under osaka, and a transfer that creates an account costs 204,600 gas instead of 21,000. Hardcoded constants would be wrong on one of them today and on both after the next fork. The fork has the chain's real rules and state, needs no faucet, and touches nothing real.
- **Linearity check:** batch cost is fitted from k = 1, 10, 20 and refused if any point is more than 1% off the line.
- **Fork source:** the built-in public RPC, never `POLICY_RPC_URL`, because anvil takes the fork URL only in argv.

### D34. Payment, day and limit rules of the decider (2026-11-08)
- **Days:** payments due the same UTC day go together. `--align-days N` lets a payment go up to N days early to join an earlier day, never late.
- **Per payment:** batched only if cheaper inside a batch than alone. Under osaka, creating an account inside a contract call costs 25,000 more, so those first payments go separately; under EIP-8037 creation costs the same either way, so they batch.
- **Per batch:** kept only if its saving exceeds the batch's fixed cost (on osaka a batch needs 3+ existing payees).
- **Limits:** regular gas ≤ 95% of 2^24 (EIP-7825; the 5% covers estimate drift), total gas ≤ 25% of the block (`--block-share`), calldata ≤ 126 KiB (geth's 128 KiB pool limit). A day that exceeds them gets several batches.
- **EIP-8037:** verified on anvil 1.9 `--hardfork amsterdam`: the 2^24 cap counts regular gas only (a batch of 1,000 new accounts used 196M gas and was mined), so the block share is what bounds state-heavy batches.
- **Verified limits under osaka:** 476 new payees fit one transaction, 478 are refused by the node. `eth_estimateGas` does not apply the cap: it returns more than 2^24 without error, so `batch run` checks the estimate itself.

### D35. Two batching methods, chosen by the user (2026-11-08)
- **Choice:** `batch setup` prints both methods' costs and a plain-language list of pros and risks (`explain.rs`), then a menu. The default is Cancel, and BatchPayer is listed first as the safer option.
- **BatchPayer:** an owner-only contract per payer that holds nothing and stores nothing. Each call carries its list and exactly the ETH to pay. The wallet stays an ordinary account. It costs the most to set up.
- **EIP-7702:** the payer's account delegates to one shared, stateless `BatchExecutor` that only accepts the account's own self-call. It is cheap to set up once the executor exists, and a little cheaper per batch. But the account runs code with power over all its funds until `batch revoke`, and another app's 7702 authorization replaces it.
- **Not offered:** EIP-7702 when the payer already has other code (another delegation), since delegating would silently replace it.
- **Rejected:** choosing for the user. The cheaper method is not always the one a user should accept.

### D36. BatchPayer and BatchExecutor contract rules (2026-11-08)
- **All-or-nothing:** any failed transfer reverts the whole batch, so every ledger entry in a batch settles the same way.
- **Exact value:** `sum(amounts) == msg.value`, or revert. Nothing can be stranded in the contract.
- **Stipend only:** `call{value: x, gas: 0}` forwards only the 2300-gas stipend, so a payee contract can't burn the batch's gas.
- **Never batch payees with code:** contracts and 7702-delegated payees are always paid separately. They might need more than the stipend, and a revert would sink everyone else's payment.
- **No storage in either contract:** BatchPayer's owner is immutable, and the executor is stateless, so a delegation can never collide with storage left by another delegate.
- **Shared executor address:** CREATE2 through the standard deterministic deployer, salt 0, so anyone can verify it from the embedded init code.
- **Verification before every batch:** BatchPayer's code hash and `owner()`, or the account's code equal to `0xef0100 || executor` and the executor's runtime code.
- **Pinned bytecode:** solc 0.8.30 with no metadata hash. The engine embeds the hex, and `tests/batch_anvil.rs` fails if it differs from `forge inspect`.

### D37. Batch runs reuse every gate of a single payment (2026-11-08)
- **Choice:** each payment is a `ResolvedTx` built by `resolve::build` and checked by Cedar. The weekly total includes earlier payments in the same run, so two overdue cycles to one payee can't each pass a weekly cap on their own. Any breach shows `over_cap_warning`, and one policy password covers the run.
- **Ledger:** one `store.reserve` per payment before broadcast, settled with the batch's receipt.
- **Approval:** one screen lists every payment with full addresses, cap usage, overdue/early and new-account flags. It needs stdin and stdout to be terminals, like D22, and defaults to cancel.
- **Live check:** before signing, each batch is estimated. A batch that wouldn't save gas, or that would break the 2^24 cap (without EIP-8037), is sent as separate transfers.
- **Why:** batching must not become a way around the caps, the ledger or the human check.

### D38. Mandate progress lives in `batch.json`, not `store.json` (2026-11-08)
- **Choice:** a sibling file with the same protections (0600, atomic rename), touched only while the store lock is held. Progress is per (chain, payer, mandate id), with a fingerprint of payee, amount, start and interval.
- **Why:** `store.rs` belongs to f010201. The ledger API (`reserve`, `settle`) already covers spend, so only progress and setups needed a new home. The fingerprint stops an edited mandate from silently inheriting another schedule's progress.
- **Unknown outcomes:** a failed send marks its cycles pending, which blocks the mandate. `batch clear-pending` resolves them by receipt, or by the user's word behind the policy password for "not paid", because a wrong "not paid" would pay twice.
- **Order:** execution stops at the first failure, and separate transfers that create an account go before batches, so a mandate's cycles are always paid in order.

### D39. Shared files changed for `batch` (2026-11-08)
- **Choice:** `lib.rs` gains `pub mod batch;` and `main.rs` gains the `batch` subcommand. `types.rs` is unchanged. No other module's file is edited: `chain.rs` repeats the few `cast` helpers it needs instead of making `cast.rs`'s private ones public.
- **Why:** AGENTS.md treats `lib.rs` and `main.rs` as the shared contract, so this is called out for the f010201 and f010202 owners.

### D40. Features taken from `f020201_smart_cont` (2026-11-08)
- **NFT hooks on `BatchExecutor`:** a delegated account runs the delegate's code for every call it receives, so without `onERC721Received` / `onERC1155Received` / `onERC1155BatchReceived` it rejected NFTs sent with `safeTransferFrom`. f020201's `RecurringDelegate` had them; ours didn't. Cost: the shared executor deploy rises (osaka 256,288 → 424,932; Sepolia 1,675,490 → 2,883,762, paid once per chain) and each 7702 batch payee costs about 35-80 gas more for the larger selector dispatch. The executor's CREATE2 address changes to `0x33642f95A90171e477D7DaCE75f94312589Fe1D7`; it was not deployed anywhere yet.
- **`--skip-missed` and skip-on-resume:** f020201 never charges missed periods in a lump (its D6). We keep paying overdue cycles by default, because a payer-pushed, human-approved run makes the backlog explicit (OVERDUE on the screen). But the user can now pay only each mandate's latest overdue cycle, and `resume` skips cycles that fell due while paused unless `--pay-missed`. Skipped cycles count as done (`paid` advances, `skipped` records them) so they are never paid later. They are recorded only after the approval screen that lists them.
- **Pause and resume per mandate:** like f020201's `pausePlan` / `resumePlan`, kept in `batch.json`. Pausing needs no password (it only stops payments).
- **Fuzz tests:** BatchPayer pays exactly the listed amounts (including repeated payees) or reverts on a value mismatch; the delegated executor never spends for any caller but the account.
- **Rejected:** the permissionless keeper and pull model (they bypass the engine's approval and caps), ERC-20 (engine-wide ETH only), and hub admin controls (nothing shared to administer in our contracts).
- **Merge conflicts avoided:** nothing under f020201's `contracts/` or `docs/contracts/` is edited here, and their AGENTS.md row is a separate hunk from ours.

### D41. `batch` reads the pipeline's `recurring` intent (2026-11-08)
- **Choice:** `mandate::parse` sends any file with an `intent` field through `input::parse` (D30), then maps each `recurring` entry to a mandate with an id derived from its payee. `mandates.json` (ARCHITECTURE.md, mandates.json: explicit ids, repeat payees allowed) still works for files written by hand.
- **Why:** the base branch's `input/recurring.rs` parses and validates `recurring` but couldn't run it (I10). `batch` already runs mandates, so this connects the two without a second parser or a change to the format. Payees are unique per request (PIPELINE-OUTPUT.md 2.4), so the payee is a stable id; the fingerprint (D38) still refuses a changed schedule under the same id.
- **Answers for I10's open questions, as `batch` implements them:** dates are UTC days; `month` keeps the start's day, clamped to the month's end; the weekly cap counts each payment when it is sent, including earlier ones in the same run; the user's own `batch run` sends later payments, after an approval screen; a failed batch stops the run, and nothing after it is sent.
- **Shared file:** `main.rs`'s refusal of `recurring` in `run` now points to `batch` (wording only).
- **Resolves:** I14.

### D42. `batch` enforces the `recurring` per-payment cap (2026-11-08)
- **Choice:** a mandate built from a `recurring` request keeps `caps[i]` (D31) as `cap_wei`. `batch run` refuses to send a payment above it, the approval screen shows "plan cap: at most X ETH per payment" next to that payment, and the cap is part of the mandate's fingerprint, so raising it under the same derived id is refused like any other schedule change. Hand-written `mandates.json` mandates have no cap (`None`) and keep their fingerprints.
- **Why:** D31 left open how the cap is enforced once recurring runs (I10). `batch` is what runs it, so the check belongs right before signing, on top of the parser's check and the payee's own per-transaction and weekly caps (which still apply through Cedar).
- **Refines:** D31, D41.

### D43. A `recurring` request can't start before its first `batch run` (2026-11-08)
- **Choice:** when a mandate built from a `recurring` request has no record in `batch.json` yet (nothing paid, skipped, paused or pending on that chain for that payer and id), `batch plan`, `batch setup` and `batch run` refuse the whole file if its start is before today (UTC). Nothing is sent, and the error names the mandate and both dates. Once the mandate has a record, missed cycles are OVERDUE as before (`--skip-missed` still applies). Hand-written `mandates.json` files are not checked, so a user can still backfill payments they owe.
- **Why:** [PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) 3.1 says `starts` must not be before the day the user approves, but `batch` paid past cycles as OVERDUE (I19). The first `batch run` is the approval, so the rule only needs checking until then; checking later runs would break OVERDUE cycles. The whole run stops, like a changed mandate or a pending cycle, rather than paying part of a request. `plan` refuses too, so the user finds out before running.
- **Edge:** if the first run stops before a mandate gets a record (a failed batch earlier in the run), and the day passes, that mandate is refused on the next run and needs a new request.
- **Refines:** D41.

### D44. The engine's `BatchExecutor` and the hub's `RecurringDelegate` stay separate (2026-11-09)
- **Choice:** an account delegates (EIP-7702) to only one of them; they are not merged into one delegate. A wallet with the hub's `Delegated7702` plans batches through our `BatchPayer` contract (`batch setup` already offers only that when the account runs other code), and a wallet on our 7702 batching pays hub ERC-20 plans in the hub's `Allowance` mode. ETH hub plans need the hub's delegate.
- **Why:** both tools already refuse to replace the other's delegation, so nothing breaks silently. Merging would tie `BatchExecutor`, whose CREATE2 address the engine embeds, to one hub's address, and collide with `f020203_MultiSingle`'s `payChunk` change to `BatchExecutor`. Resolves I17. Recorded on the contracts side as `docs/contracts/` D12.

### D45. The hub's `BatchPayer` mode becomes `Allowance`; hub charges stay outside the caps (2026-11-09)
- **Choice:** in `contracts/`, `Mode.BatchPayer` is renamed `Mode.Allowance` (same enum value, so the ABI doesn't change) and `bin/recurring` takes `allowance` instead of `batch`. "BatchPayer" now means only our per-payer push contract. Charges the hub's keeper makes through `processDue` are not counted by Cedar or the ledger; this is INADEQUACIES #30, and counting them is left to `docs/contracts/` I1 and I2.
- **Why:** after f020201 merges, both meanings would sit on `f0202_recurringpolicy`. The hub's mode pulls with an ERC-20 allowance and batches nothing, so it gets the new name. For the caps, the payer's on-chain `accept` (fixed payee, amount, token and interval) and the hub's per-token `maxAmount` are the guards today; reading hub logs into the weekly total is a larger engine change. Resolves I18. Recorded on the contracts side as `docs/contracts/` D13.

### D46. One-off multi-payee `pay` runs in one of four modes the user picks once (2026-11-09)
- **Choice:** a `pay` request with more than one payee runs in the user's saved mode, chosen in `policy-engine settings`, never asked per run:
  - **A:** no batching. One transaction per payment; each succeeds or fails on its own, and a failure no longer stops the others.
  - **B (default):** every payment in one batch transaction; any failure reverts all of it.
  - **B.1:** batched in chunks; a failure reverts only its own chunk.
  - **B.2:** batched in chunks; a failed payment is skipped and its ETH refunded in the same transaction, the rest go through.
- **The mode decides what fails together; the decider (`multi/plan.rs`) only picks the cheapest way to keep that promise.** It never switches mode on its own. When another mode would be cheaper (fewer than about 3 payees, or the one-time setup not yet recovered), the approval screen says so with the amount.
- **Decider rules:** payees with code (contracts, 7702-delegated wallets) are always separate transactions, in every mode, because batching forwards only the 2300-gas stipend. A batch of one is never sent (a plain transfer fails the same way and costs less). Chunks are as large as the per-transaction limits allow (D34's 95% of 2^24, 25% of the block, 126 KiB of calldata), because fewer chunks means less fixed gas. Payments that create an account stay in the batch even on osaka, where that costs 25k more, because the mode's promise comes first; the screen shows the extra cost.
- **B that doesn't fit one transaction** is refused, and the user may switch the run to another mode behind the policy password. With 100 payees (D50) this can't happen today.
- **One payment** is one transaction in every mode, so it keeps the original path (`cast::preflight`, `approval::render`, `cast::send`) and no mode reminder.
- **Gas numbers:** the decider prices with the calibrated profile (D33) plus `payChunk`'s extra (3,000 per chunk, 300 per payee, rounded up). What is signed is each transaction's live estimate.
- **Why:** the user asked for complete control over failure behaviour, decided away from the payment screen. Gas is a reason to suggest a mode, not to override one.
- **Rejected:** asking for the mode on every run (the user chose a standing preference); auto-switching to the cheapest mode (it silently changes what fails together); batching payees with code with more gas (they could burn the chunk's gas or revert others).
- **Supersedes:** the partial-failure part of D30 ("the first failure stops the run") for multi-payee runs.

### D47. Changing the batching mode needs the policy password; three wrong tries cancel the run (2026-11-09)
- **Design decision, provisional (asked for as "note it for now").**
- **Reminder:** every multi-payee approval screen starts with the mode in force, says whether it is the saved choice or changed for this run, and gives a one-line worked example of what a failure means in that mode.
- **Changing it on the approval screen:** `[m]` asks for the policy password (the same Argon2id password as cap overrides, D7). Only trying to change counts; reading the screen is free. Right password: pick a mode for this run, and optionally save it as the default. Three wrong tries cancel the whole run before anything is signed or reserved.
- **Changing it in `policy-engine settings`:** always needs the password, in either direction. If no password exists yet, one is created first (like a first cap, D6).
- **Batching method** (BatchPayer contract or EIP-7702) is per wallet. It is asked once, on the wallet's first batched run, without a password (a first choice, like a first cap), and saved. Changing it later is in `settings`, behind the password.
- **Stored in** `settings.json` beside the store (0600, atomic rename, read only under the store lock).
- **Why:** the mode decides who gets paid when something fails, so a reflexive key press, the pipeline or a script must not change it mid-payment. Reusing the policy password keeps one secret for "I really mean to loosen or change what I set up".
- **Limit:** like the store, the file can be edited by anything running as the user (INADEQUACIES #1).

### D48. Chunks keep one wallet's nonce order; a watchdog handles stuck transactions with the user deciding each time (2026-11-09)
- **The constraint:** one account's nonces are strictly sequential. A transaction that is **mined and reverts** still uses its nonce and never blocks later ones. A transaction that is **not mined** (underpriced, dropped) blocks every later nonce. So chunk independence is guaranteed for failures, not for an unmined chunk.
- **Choice:** every transaction of the run is broadcast at once with an explicit `--nonce` (`cast send --async`), then watched:
  - **Broadcast failure:** if the node didn't take it (the pending nonce didn't move), the user chooses Retry, Skip (its payments are reported as not sent) or Stop, and the **nonce is reused by the next transaction**, so a skipped one never leaves a gap that would strand the rest.
  - **Stuck:** the lowest unmined nonce counts as stuck after 3 blocks, or at once when the base fee is above its max fee. The user is shown what waits behind it and chooses each time: wait 3 more blocks, speed up, cancel, or stop watching.
  - **Speed up:** same nonce and contents, both fees at least +12.5% (geth refuses a replacement that raises the max fee or the priority fee by less than 10%: "replacement transaction underpriced"; 2.5% is rounding margin), the tip at least the node's current suggestion, the max fee at least 2 x base fee + tip so it can be mined. The extra worst-case cost is shown first. It needs the keystore password (cast signs again), not the policy password: payees and amounts can't change.
  - **Cancel:** a 0-ETH self-send at the same nonce with the bumped fees. Whichever version is mined decides the outcome; a mined cancel reports the payments as cancelled.
  - **Stop watching:** outcomes stay unknown; their ledger entries stay pending (D8).
- **Fees:** max fee 2 x `eth_gasPrice` (D19), tip `eth_maxPriorityFeePerGas` capped at the max fee, both passed explicitly so a replacement can be computed.
- **Rejected:** one funded sub-wallet per chunk (extra funding transactions and keystores, and caps and the ledger would have to follow several wallets); ERC-4337 parallel nonce keys (needs a bundler, an outside service and trust boundary); automatic fee bumps (the user asked to decide each time).

### D49. `payChunk` on BatchPayer and BatchExecutor (2026-11-09)
- **Choice:** both contracts gain `payChunk(bytes32 chunk, address[] to, uint256[] amounts, bool atomic)`; `pay` is unchanged, so recurring batching (D36) works as before.
  - The sum is checked against `msg.value` **before** anything moves, so a short value can never look like failed payments.
  - `atomic = true` reverts on any failed transfer (B, B.1). `atomic = false` skips it, logs `PaymentFailed(chunk, index, payee, amount)`, and refunds the skipped total to the owner in the same call (B.2). The executor keeps it in the account instead (the account paid itself the value).
  - Every chunk logs `ChunkPaid(chunk, paid, failed, refunded)`. The engine reads outcomes only from logs by the expected emitter (the BatchPayer, or the delegated wallet itself) under the run's chunk id, and only if the summary and the failure logs agree; otherwise the chunk's payments are reported unknown, never paid.
  - Same rules as D36 otherwise: owner-only or self-only, stipend-only transfers, no storage.
- **Chunk id:** `keccak256("policy-engine/f020203/<run id>/<label>")`. Run ids are `R-` plus 8 hex characters; payments are `R-…-C2-P5` (chunk) or `R-…-S1-P4` (separate), numbered by file order.
- **B.2 gas:** the live estimate covers the success path only, so B.2 chunks sign with estimate + 10% + 15,000; without it one skipped payment's log and refund could run the chunk out of gas and revert everyone.
- **Bytecode:** both change, so the shared executor's CREATE2 address is now `0xB26016289b4E1bbD38e252D2459f69cb3Ff3cc8A` (not deployed anywhere, I13). A BatchPayer deployed before this has no `payChunk`; the engine checks the deployed code against today's runtime (immutable `owner` words normalised) and asks to deploy a new one.
- **Tests:** 8 new forge tests (22 in all, including a fuzz of exact value movement in both modes) and `tests/multi_anvil.rs`.

### D50. At most 100 payees per `pay` file (2026-11-09)
- **Choice:** `input::MAX_PAYEES` goes from 10 to 100.
- **Why:** 100 payees fit one batch transaction on both chains (osaka: about 3.8M gas even if all are new accounts; Sepolia under EIP-8037: about 20.5M with all new accounts, inside the 25% block share of a ~200M block; calldata about 6.4 KB of 126 KiB), so mode B is never refused at 100. The approval screen scrolls (ratatui).
- **Costs:** mode A with 100 payees is 100 transactions and 100 keystore password prompts; preflight estimates every separate payment (I8). A 100-payee file is about 6 KB, over D29's planned 4 KiB spool limit (I24).
- **Refines:** D30's provisional limit.

### D51. Multi-payee run order: reserve everything, then send, then report every payment (2026-11-09)
- **Choice:** after resolution and Cedar (unchanged, including one password for every over-cap payment), `multi::run` checks the chain, reads payee facts, applies D46-D48, estimates each transaction live, checks the balance covers every value plus every gas limit at the max fee, and shows one approval screen (ratatui pager; stdin and stdout must be terminals, D22; the screen is printed to stdout afterwards so it stays in the scrollback). On `y` every payment's ledger entry is reserved as pending before the first broadcast.
- **Outcomes per payment:** paid, failed (reverted chunk, reverted transfer, or skipped and refunded), cancelled, not sent, or unknown. Paid settles as sent; failed, cancelled and not sent settle as reverted (they stop counting toward weekly caps); unknown stays pending.
- **Report:** every payment with its id, payee name, full address, amount, outcome and hash, then the unpaid ones again. Exit code 0 only if every payment was paid.
- **Shared files changed:** `lib.rs` (`pub mod multi`), `main.rs` (`run` hands multi-payee runs to `multi::run`; new `settings` subcommand), `input/mod.rs` (`MAX_PAYEES`), `Cargo.toml` (`ratatui = "=0.30.2"`). In `batch/` (same owner): `chain.rs` gains `send_async`, `pending_nonce`, `base_fee`, `priority_fee`, `receipt_with_logs`; `run.rs`'s setup steps take a `SetupCtx` instead of a mandates context so `multi` reuses them; `plan.rs` exposes `Limits`.
- **Removes:** INADEQUACIES' former #16 ("a multi-payee `pay` is not atomic"): mode B makes it atomic, and B.1 and B.2 let the user choose less.

### D52. Unlisted payees stay uncapped (2026-11-09)
- **Choice:** a payee that isn't in the payee list (one-off, "Not now", never-ask, or an unsaved address in `batch`) gets no cap, and Cedar allows it. The approval screen says "One-off payee: no cap applies", and the user's `y` is the check.
- **Why:** a cap is the most the user expects to pay someone they already pay, so it warns when spending to that person climbs past what they thought it would be. No such expectation exists for someone the user has never paid, or chose not to save, so a cap (even 0 ETH) has no meaning there.
- **Rejected:** a 0 ETH cap that forces the policy password for every unlisted payee (proposed after an outside review flagged unlisted payees as bypassing the caps; implemented and reverted on this branch), and a non-zero default cap.
- **Resolves:** I4. INADEQUACIES #3 stays, reworded as a limit by design.

### D53. `store.json` is validated on load (2026-11-09)
- **Choice:** `Store::open` runs `Data::validate`: payer and payee names must be in the normal form `input::name` produces (a-z, 0-9, space, `_`, `-`, at most 32), keystore accounts must pass `input::account`, and no name or address may appear twice among payers or among payees. A failure stops every command with "edited outside policy-engine".
- **Why:** a hand-edited store could put terminal escape codes or look-alike text on the approval screen, an option-like string into `cast --account`, or two addresses behind one name, all of which the CLI refuses on input.
- **Limit:** a valid-looking edit (a changed address, a removed cap, a new password hash) still passes. Only a separate OS user stops that (INADEQUACIES #1, D29, I11).

### D54. `cast send` stderr is captured and scrubbed (2026-11-09)
- **Choice:** every `cast send` (`cast::send`, and `Chain::send`/`send_async` when interactive) pipes stderr and prints it after cast exits, through `cast::scrub`, which replaces the RPC URL with `scheme://host[:port]` and also removes its user info and its path/query wherever they appear on their own. `chain.rs`'s copy of `redact` is gone; it re-exports `cast::redact`.
- **Why:** cast reads the keystore password from `/dev/tty` (rpassword), not stderr; checked on cast 1.9.0 with stderr redirected under a pseudo-terminal. So stderr never had to be inherited, and inheriting it could print a keyed RPC URL to the terminal or a log.
- **Cost:** cast's warnings appear when it exits, not while it waits for the receipt.
- **Removes:** INADEQUACIES #14.

### D55. `clear-pending` settles stuck ledger entries for `run` (2026-11-09)
- **Choice:** `policy-engine clear-pending [--network]` walks every pending ledger entry on that chain. With a hash (stored, or typed at "Check a transaction hash") the receipt decides: sent or reverted. Without a receipt the user picks: leave it pending, it was paid (sent, still counts), or it was NOT paid (reverted, stops counting), and the last needs the policy password if one is set. Same rules as `batch clear-pending` (D37), for the ledger instead of `batch.json`.
- **Why:** a failed or abandoned send left its entry pending for 7 days, counting toward the weekly cap, so a flaky or hostile RPC could block legitimate payments with no way out short of editing the store.
- **Rejected:** deciding from the payer's nonce automatically (the ledger doesn't record the payer or nonce, and a signed transaction can still be mined later from someone's mempool).
- **Shared file changed:** `main.rs` (new `clear-pending` subcommand; I28).
- **Removes:** INADEQUACIES #11 and #28.

### D56. A plain ETH payment may use at most 100,000 gas (2026-11-09)
- **Choice:** `cast::check_payment_gas` refuses a payment whose live estimate is above `cast::MAX_PAYMENT_GAS` (100,000), in `cast::preflight` (single `run`, `batch run`'s separate payments) and for mode A/separate payments in `multi`. Batched payments only ever go to EOAs, so their gas is already bounded per payee.
- **Why:** caps limit the value, not the gas. A payee whose code burns gas on receipt could make a small capped payment cost far more. 21,000 for an EOA plus a wallet contract's `receive` fits well under 100,000.
- **Limit:** the gas *price* is still whatever the RPC reports (shown on the approval screen, not capped). INADEQUACIES #8 now says that.

### D57. `batch` reads only the pipeline's `recurring` intent (2026-11-09)
- **Choice:** `mandate::parse` sends every file through `input::parse` and accepts only `Request::Recurring`. The hand-written `mandates.json` format (explicit ids, `daily`/`weekly`/`monthly`/`<n>d`, repeat payees, up to 2,000 mandates) is removed, with its parser, `MAX_MANDATES`, `MAX_PAYMENTS` and `MandateFile::from_request`. The past-start check of D43 now applies to every mandate. The internal `Mandate` type and the planner are unchanged.
- **Why:** recurring payments should have one input, the format the pipeline produces and `docs/PIPELINE-OUTPUT.md` specifies; two formats meant two parsers and two sets of rules for the same thing.
- **Cost:** no `<n>d` intervals, no paying one payee twice in a file, no chosen ids. Progress in an existing `batch.json` recorded under a hand-picked id isn't matched by the derived id, so such a mandate starts fresh (and is refused if its start is in the past).
- **Supersedes:** the part of D41 that kept `mandates.json` for hand-written files.

### D58. Branch PLAN files are deleted (2026-11-09)
- **Choice:** `PLAN-f010201.md`, `PLAN-f010202.md`, `PLAN-f020202.md`, `PLAN-f020203_MultiSingle.md` and `PLAN-f020204_securitybugs.md` are removed, and ARCHITECTURE no longer lists them. `PLAN-f0103_output-decision.md` (the pipeline → engine handoff design behind D29, not implemented) is kept, renamed `HANDOFF-PLAN.md` and linked from ARCHITECTURE; D29's link to it uses the old name. The link to `PLAN-f020202.md` in ISSUES (I29) is left as written and points at the file as of commit `7b490b2`.
- **Why:** the branches they planned have landed or been superseded; ARCHITECTURE, DECISIONS, ISSUES and INADEQUACIES describe the current state, and the plans had gone stale.
- **Cost:** the deleted plans are only in git history, e.g. `git show 7b490b2:docs/policy-engine/PLAN-f020202.md`.

### D59. Spool handoff details: two users, name export, no replay refusal (2026-11-09)
- **Choice:** D29 stands, with these changes. The pipeline runs as the human's login user, which is the only member of `pe-submit`; the human runs every engine command as the engine user through a `pe` wrapper (`sudo -u policy-engine`, password required). The engine user's home is `/var/lib/policy-engine`, so the existing default paths put `store.json`, `batch.json`, `settings.json` and the keystores there with no path code. The pipeline writes inbox files with mode `0644` (not `0640`: the engine user is in neither the human's group nor `pe-submit`; `inbox/`'s `1730` keeps other users out). `next` opens with `O_NOFOLLOW | O_NONBLOCK` (a FIFO would block the open), checks regular file, `nlink == 1` and at most 64 KiB (not 4 KiB: a 100-entry `recurring` file is about 13 KB, I24). The SHA-256 is recorded (in the claimed copy's name and a new optional `request` field on ledger entries) but never refuses a request. Every store save also writes `share/directory.json` (payer and payee names and addresses only, `0640`, group `pe-submit` through a setgid directory) for the pipeline. `next` on a `recurring` request files it in `done/` and prints the `batch plan` command. A setup script creates the user, group, directories, sudoers rule (`env_keep` for `POLICY_RPC_URL`) and wrapper, and installs `cast` and `policy-engine` into `/usr/local/bin`. The spool is the main path in the README and demo; `run <file>` stays for tests. Linux and WSL (Linux filesystem, pipeline included) only. Full design: [HANDOFF-PLAN.md](HANDOFF-PLAN.md).
- **Why:** with `0640` the engine couldn't read the pipeline's files. The pipeline reads `store.json` for saved names (`pipeline/core/directory.py`, a pipeline-side choice), and after D29 it would silently fall back to an empty directory. A hash refusal blocks a legitimate identical request (the same payment every week, or a resubmission after a cancel) while protecting nothing, since the only writer can submit new requests anyway; the approval screen is the gate. `sudo`'s `secure_path` and `env_reset` drop `~/.foundry/bin` and `POLICY_RPC_URL`.
- **Rejected:** a third OS user for the pipeline (the human would run the pipeline through `sudo` too, for little gain while the model's output is data, not code); checking that the file owner is in `pe-submit` (only members can create files in a `1730` inbox, and it needs a group lookup); a request id and creation time in the format (only needed for a replay gate); claiming batch folders with a manifest (several payees are one file since D30); macOS paths (no user for it).
- **Refines:** D29 (its link to `PLAN-f0103_output-decision.md` now means [HANDOFF-PLAN.md](HANDOFF-PLAN.md), D58).
- **Status:** decided, not implemented (I11).

### D60. Spool handoff implemented: filing by ledger entries, `spool/` 0710, export only for the default store (2026-11-09)

- **Choice:** `policy-engine next [--network]` and a global `--spool` (default `$HOME/spool`) implement D29 and D59 in `src/spool.rs`, with `scripts/setup-engine-user.sh` for the one-time setup. Details the plan left open:
  - The claimed copy is filed by the ledger entries the run reserved: none → `rejected/`; all sent or reverted → `done/`; any pending → stays in `processing/` with its pending entries. `pay`'s exit code can't say this: a policy denial and a reverted send are both errors.
  - A file that fails a claim check (symlink, FIFO, hard link, over 64 KiB) is unlinked from `inbox/` and reported; nothing is copied for it. Left in place, it would be the oldest file forever.
  - `spool/` itself is `policy-engine:pe-submit 0710`, so the group can reach `inbox/` without listing the spool. The plan's layout table had no row for it.
  - Only the default store exports `share/directory.json` (`$HOME/share`), so tests and `--store` runs never write into a real `share/`. `Store::open` also exports when the file is missing, for a `store.json` moved in by hand.
  - `pay` (shared by `run` and `next`) now takes the locked store, so `next` holds the lock from claim to filing. The request hash reaches ledger entries through `Store::request`, which `reserve` copies; `reserve`'s callers are unchanged.
  - `next` itself has no automated send test (the approval screen needs a terminal). `tests/spool.rs` runs the binary for everything up to signing; the `pay` flow it calls is the one `run` uses.
- **Why:** smallest change that matches HANDOFF-PLAN.md; every check is on the engine side, as F4 requires.
- **Fixes:** INADEQUACIES #21 (`batch.json`) and #26 (`settings.json`) are removed: they now share #1's protection, and #1 is narrowed to installs that skip the setup script.
- **Rejected:** filing by exit code (can't tell a denial from a revert); leaving a refused file in `inbox/` (blocks the queue); exporting for any `--store` path (tests would write into the developer's `~/share`).
- **Status:** implemented (I11). The setup script is syntax-checked but not yet run as root.

### D61. Payment history moves to SQLite, in its own file (2026-11-09)
- **Choice:** history lives in `$XDG_STATE_HOME/policy-engine/policy-engine.db`. `store.json` keeps configuration (payers, payees, password hash) and the ledger it already had. A single-payment `run` also writes a history row, so `log`, the tag list and `reconcile` have a queryable record; `store.json`'s ledger is copied into `transactions` once by `import_legacy`, tagged `uncategorized`, so `log` shows payments made before the upgrade.
- **Why:** every `reserve`/`settle` rewrote the whole JSON file, there was no read command, and the same list served both the cap and any future audit. SQLite gives indexes, concurrent readers and a real query language without running a server. Keeping the file separate means the config lock does not block a `log` read.
- **Read/write split:** `storage::Reader` opens `SQLITE_OPEN_READ_ONLY` with `query_only=ON`; only `storage::Writer` may insert or update. A bug in the read path cannot change a weekly cap.
- **Dependency:** `rusqlite` with the `bundled` feature, so the build carries its own SQLite and does not need a system package.
- **Write-ahead:** kept from D8. `reserve` commits before broadcast and `settle` fills the receipt, so a crash leaves a pending row that `reconcile` can settle.
- **Refined by:** D66, which leaves the weekly cap on the config ledger after the f0302 merge.

### D62. Tags are chosen before the payment and are a flat, user-owned list (2026-11-09)
- **Choice:** `run --tag` carries the tag the user picked. `tags` and `transaction_tags` are a many-to-many pair, so one payment can carry several. Unknown tags are offered for creation at a terminal; a script must add one first with `tag add`. `uncategorized` is seeded, and `tag remove` hides a tag instead of deleting it.
- **Why:** the user selects the tag, so the LLM never classifies a payment and there is nothing to audit or reclassify. A flat list matches how the user names their own categories; a hierarchy would be an invented structure. Storing several tags keeps `food` plus `subscription` possible.
- **Rejected:** `parent_id`, aliases, tag kinds, `confidence`, `llm_model`, `llm_prompt_version` and `raw_label`. They only make sense if an LLM assigns the tag.

### D63. Time is stored in UTC; the client converts the calendar window (2026-11-09)
- **Choice:** `occurred_at` and `created_at` are Unix seconds. The client turns "June" or "the past 4 days" into a `[from, to)` UTC range before querying. No `tz_name`, `tz_offset_minutes`, `local_date` or `local_month` columns.
- **Why:** one stored representation cannot be wrong for two clients in different timezones. The client already knows the user's offset, including DST, at the moment of the request.
- **Limit:** a client with the wrong offset produces a wrong month. Recorded in [INADEQUACIES.md](INADEQUACIES.md).

### D64. Wei is exact text; gwei is the SQL aggregate (2026-11-09)
- **Choice:** `amount_atomic` is `TEXT` (canonical decimal), and `amount_gwei` is `INTEGER`. Weekly totals are summed in Rust from the decimal strings.
- **Why:** SQLite's `SUM` on wei overflows `i64` above about 9.22 ETH and falls back to `REAL`, losing precision. `i64::MAX` gwei is about 9.2 billion ETH, so the gwei column is safe for aggregates, and it matches the unit Cedar already compares (D2). Exact values stay in the text column for display and reconciliation.
- **Rejected:** `INTEGER` wei (overflows), `REAL` wei (rounds), and a split high/low pair (exact but every query and insert pays for it).

### D65. Red-team fixes for history and reconcile (2026-11-10)
- **WAL permissions:** SQLite creates `-wal` and `-shm` with the process umask. In a shared directory they were `0644` while the database was `0600`, exposing recent rows. `Writer` now chmods all three to `0600` after every write, and a test runs in a `0755` directory.
- **Reverted receipts need the password:** `reconcile` used to mark a pending row `reverted` from one RPC response. A lying provider could rewrite the record. Reverts now need `--accept-reverted` and `password::check`; the default leaves the row pending.
- **Settled rows are immutable:** `settle` now updates `WHERE status = 'pending'` and errors otherwise, so a late reconcile cannot overwrite a sent row.
- **Receipt hashes are validated:** `parse_receipt` requires `0x` plus 64 hex. A hostile RPC can no longer store control characters in `tx_hash`; `Reader` also strips control characters from every string it returns, so `log` cannot emit terminal escapes from a tampered legacy row.
- **The tag is on the approval screen:** `approval::render` takes the selected tags and prints them, so a payment cannot be recorded under a category the user never saw.
- **Chain filter:** `reconcile` only looks at pending rows whose `chain_id` matches the chosen network.

### D66. The config ledger stays the source of the weekly cap; SQLite is the history (2026-11-10)
- **Numbering:** this branch's decisions were written as D27-D31 on top of the doc set before f0302 landed; they are now D61-D65.
- **Choice:** after merging `f0302-logging-tagging-engine-user-and-handoff`, every payment path (single `run` and `next`, `multi::run`, `batch run`) reserves and settles in `store.json`'s ledger, and the weekly cap counts that ledger, as f0302 has it since D53-D60. The SQLite row is written for single-payment runs only and feeds `log`, the tag list and `reconcile`.
- **Why:** the parent branch reworked the ledger (validation on load, D53; the spool request hash, D60; `clear-pending`, D55) and the batch and multi-payee paths depend on it. Letting SQLite be the cap for single payments while the other paths read the ledger would make the same payment count in one place and not the other: an over-count after a crash, or a cap that frees itself when the two files disagree. One cap source for every path keeps the rule the user sees on the approval screen true everywhere.
- **Cost:** a multi-payee or batch payment is absent from the history, so `log` totals can fall behind the cap, and `clear-pending` settles the ledger but not the history row. Both are tracked in [ISSUES.md](ISSUES.md) (I32, I34).
- **Supersedes:** the part of D61 that made SQLite the weekly cap's source of truth.

### D67. Review fixes: `reconcile` gets a hash, and the history is not the cap (2026-11-10)
- **Hash on a failed send:** `Writer::reserve` writes no hash and only `settle` writes one, so before this `reconcile` could only ever see legacy imports. When `cast send` exits non-zero after printing a receipt, `cast::send` now returns `cast::Unconfirmed` with the validated hash, and `main.rs` stores it on the pending row with `Writer::record_hash` (only on a pending row without a hash). A failure with no receipt still leaves no hash (I32).
- **What `--accept-reverted` protects:** since D66 the weekly cap counts `store.json`'s ledger, so the password on `reconcile --accept-reverted` guards the history record only. It frees no allowance; `clear-pending` does that (D55). The help text and ARCHITECTURE said otherwise and are corrected. No cap rule changed.
- **Removed:** `Writer::week_total_wei`, unused since D66.
- **Approver:** `SUDO_USER`, falling back to `USER`, so a run through the `pe` wrapper (D60) records the human.
- **New tags after approval:** `select_tags` returns the tags to create, and `run` saves them only after the approval screen is confirmed, so a cancelled payment leaves no new tag.
- **Not done:** an end-to-end test of `run` writing the history row. The approval screen needs a terminal, so the binary cannot be driven from `cargo test`; `storage` tests cover `reserve`, `record_hash`, `pending` and `settle` directly.

### D68. WinSol client: `policy-engine serve` (2026-11-11)
- **Choice:** `serve` connects to `winsol-bridge`'s `engine.sock` and answers `review`. The extension asks for the policy password and the approval, and signs; the engine builds unsigned transfers with `cast mktx --raw-unsigned`, checks each signed one against its unsigned bytes and the payer's address (`winsol/verify.rs`, k256 and rlp, both already in `Cargo.lock`), and publishes with `cast publish`. One plain transfer per payment, so the extension can decode every transaction. Recurring requests stay on `batch`. Closes extension ISSUES I2.
- **One request at a time:** a `review` that arrives while another request waits for a password or approval is queued and run in order afterwards, not dropped. A request already running or queued is not queued twice. The queue survives a reconnect to the bridge, because the extension that asked is still waiting.
- **Size limit stays at 900 KiB:** the bridge forwards an engine line to the extension in one Native Messaging frame, and Chrome disconnects a host that sends a frame over 1 MiB. Raising the engine or bridge limit (proposed in PR #26) would turn an over-large approval into a lost connection. Instead the engine measures the approval first and stops the request with `request.error` code `too_large`.
- **Request ids:** `review` names a spool file. `spool::claim_named` accepts only 1-64 letters, digits, `_` or `-`, so the id can't reach outside `inbox/`.
- **A broadcast the node refused:** when `cast publish` fails and the node doesn't know the transaction's hash, the history row becomes `abandoned` and the ledger entry is settled not paid, so the cap is freed. If the node knows the hash or can't be asked, the outcome is unknown and both stay pending.

### D69. Secrets, not sudo: `pe` stops asking for the sudo password (2026-11-11)
- **Choice:** the sudoers rule becomes `<human> ALL=(policy-engine) NOPASSWD: /usr/local/bin/policy-engine`. What protects the money is the two secrets the engine asks for itself: the keystore password (every `cast send`) and the policy password (anything that loosens policy or adds trust).
- **Why:** typing the sudo password on every `pe` command was the main usability cost of D59, and it only guarded the same commands the two secrets already guard, except for adding a payee.
- **`payee add` needs the policy password** (or creates it when none is set), as does saving a payee from the prompt during a payment (`admin::save_new_payee`). A saved payee is shown as known on the approval screen, so adding one adds trust.
- **Audited, unchanged:** `payer add` (signing from a wallet still needs its keystore password); `tag add` / `tag remove` (labels only); `settings` and `batch` (batching mode; every send still needs the keystore password); `clear-pending` "not paid" and `reconcile --accept-reverted` (already need the policy password when one is set).
- **Cost:** any process running as the human can now run `pe`, read history through it, and answer `[y]` on a screen through a pty. It still can't sign or loosen policy without a secret. If no policy password is set yet, such a process could set one first, so the setup script now says to set it straight away (INADEQUACIES #39).
- **Supersedes** the "no `NOPASSWD`" line of D59 and HANDOFF-PLAN.md.

### D70. The pipeline reads through `pe query`, behind a switch that stays on (2026-11-11)
- **Choice:** `query directory | caps | schema | sql` print JSON and answer only while `pipelineReads` is set in `store.json`. `pipeline allow` (policy password) sets it and `pipeline deny` clears it. It doesn't expire.
- **Why not time-limited grants:** the user found re-granting every few hours unfriendly. Since D69 the switch isn't a security wall anyway (anything running as the human can run `pe pipeline status` and `query`); it is the user's statement that the pipeline may ask. The data it exposes can't move money.
- **Analytics:** the model gets the question and `query schema` only, and writes one `SELECT`; the engine runs it in a sandbox (ARCHITECTURE, "Pipeline queries"); the pipeline shows the rows and the SQL to the user and never feeds rows back to the model. Rejected: a fixed query grammar (the user wants the model to write the query the engine runs) and letting the model see rows (a cloud backend would get the payment history).
- **Reads don't take the store lock** (`store::load`), so the pipeline can ask while `next` waits at an approval screen.
- **Not done:** turning `*_gwei` result columns into ETH. The pipeline converts integers exactly; the schema notes tell the model to name such columns `*_gwei`.

### D71. Config changes from the pipeline are proposals: the `config` intent (2026-11-11)
- **Choice:** a new intent, `{"intent":"config","changes":[...]}` with `payee_add`, `payee_set_cap`, `payee_remove` and `tag_add` (PIPELINE-OUTPUT 3.2). It goes through the spool like a payment. `next` applies all the changes to a copy of the store (any failure rejects the file), shows one line per change, asks `[y]/[n]`, then the policy password if any change adds a payee, loosens a cap or removes a capped payee, then saves. Applied → `done/`, otherwise `rejected/`.
- **Why:** prompt injection in a document must not be able to change policy. The user approves every change, and the policy password guards the risky ones, like `payee set-cap`.
- **Left out on purpose:** payers, the policy password, keystores, batching settings and `pipeline allow`. Those stay admin commands only the user runs.
- **No Cedar action:** the gate is the approval and the password, as for the admin commands.

### D72. The engine runs as a daemon behind a Unix socket (2026-11-11)
- **Choice:** `policy-engine daemon` serves clients on `/run/policy-engine/engine.sock`, one JSON object per line ([../ENGINE-SOCKET.md](../ENGINE-SOCKET.md), types in `policy-engine/proto`). It runs as a systemd service under the `policy-engine` user (`scripts/policy-engine.service`). The socket is 0660 with group `pe-clients`; the user is the group's member. There is no sudoers rule and no `pe` wrapper.
- **Why:** running every command through `sudo -u policy-engine` and a spool was the main friction (the user asked for a prompt followed directly by the approval gate). A long-running process under its own user keeps the isolation (the user's processes can't read the store, history or keystores, attach a debugger, or replace the binary) while the client only sends requests and answers prompts.
- **Threat model (agreed with the user):** the LLM, not other software running as the user. A socket tells the engine the peer's uid, not which program it is, so "only the pipeline can talk to it" means "only processes of a `pe-clients` member". Pipeline code is trusted (CaMeL); model output can't reach the code that answers prompts. Caps are the backstop against anything else (INADEQUACIES #41).
- **Prompts over the socket:** the approval card, the policy password, a new policy password, the keystore password for a new wallet, and config confirmation. The card is built from resolved data only (`engine-proto::Card`), never from request text.
- **Admin moves onto the socket:** `password_set`, `payer_add`, `pipeline_allow/deny`, and payee and tag changes as `config` requests. The policy password rules are those of D69: adding a payee, loosening a cap, removing a capped payee and allowing reads need it.
- **Not moved yet:** `recurring`, multi-payee modes and batching, `reconcile`, `clear-pending` and tags on a payment stay on the legacy CLI, reachable only as the engine user. Several payments in one daemon `pay` are plain transfers with consecutive nonces, as WinSol's flow did.
- **Supersedes** the sudo parts of D59 and D69 (`NOPASSWD` rule, `pe`).

### D73. WinSol and the spool are removed (2026-11-11)
- **Choice:** the user dropped the browser extension: `extension/`, `docs/extension/`, `src/winsol/`, `tests/winsol.rs` and `policy-engine serve` are deleted. The spool (`spool.rs`, `next`, `--spool`, `inbox/`, `share/directory.json`, the `pe-submit` group, HANDOFF-PLAN.md) is deleted too: the socket carries requests and names (`query directory`).
- **Kept from WinSol:** the engine's review flow (now `daemon/pay.rs`), the unsigned-transaction build (`cast::mktx_unsigned`), `cast publish` with the "did the node take it" check, and the signed-transaction check (now `daemon::sign::check`).
- **Supersedes** D59, D60 and D68. `query` and `pipeline allow/deny` (D70) and the `config` intent (D71) move from CLI commands and the spool to socket messages; their rules don't change.

### D74. Signing in the daemon, with the keystore password on every transaction (2026-11-11)
- **Choice:** the approval card is answered with the payer's keystore password. The daemon decrypts the Foundry keystore in its own memory, signs the approved transactions with `k256`, checks each against the approved bytes and the payer's address, wipes the key, and publishes with `cast publish`. Three wrong passwords decline the payment.
- **Why the password stays:** the user chose to keep the keystore password per transaction rather than unlock once per boot.
- **Why not `cast send --account`:** a daemon has no terminal for cast's `/dev/tty` prompt, and the other ways to hand cast the password (`--password` in argv, which `/proc` shows to every user; `ETH_PASSWORD` or a password file) expose it more than decrypting in-process does. The key never leaves the process.
- **Rejected:** encrypting the key with the policy password and decrypting it with the keystore password (raised by the user): a symmetric key can't be split across two passwords that way, and only the policy password's Argon2id hash is stored, which can't serve as a key.
- **Supported keystores:** Web3 Secret Storage v3 with scrypt and AES-128-CTR, which is what Foundry writes. Others are refused.
- **Safety rule wording:** AGENTS.md's "never handle private keys" now says that keys are decrypted only inside the daemon's signing call, from a keystore, with the user's password; nothing writes, logs or passes a key.

### D75. Test build: the wallet's model is Groq, and it sees everything (2026-11-12)
- **Choice:** `wallet/src/llm.rs` sends what the user types to Groq (`qwen/qwen3.8-27b`, `GROQ_MODEL` to change; key from `GROQ_API_KEY` or `~/.config/wallet/groq.key`) and maps its one JSON action (`chat`, `pay`, `config`, `sql`, `caps`, `directory`) onto the mock's `Reply`. Without a key the rule-based mock answers, as before. The call goes through `curl` with the key in a config block on stdin, so it is not in `ps`; no HTTP crate.
- **What the model sees:** the request, the last 12 turns, the directory with addresses and the history schema (fetched while pipeline reads are on), and, for a `sql` answer, the question, the SQL and the rows, to write a one-line answer under the table. **This supersedes ENGINE-SOCKET §4's "never send rows back to the model" and its non-local-model warning for this test build only**: the user is testing with dummy data and asked for no warnings. The real pipeline (I36) keeps both rules.
- **What it never gets:** passwords (prompts are answered by keystrokes in the modal), and admin requests: `set password`, `allow reads`, `deny reads` and `add wallet` are fixed commands the wallet handles before any model call (`pipeline::is_command`), so model output can't turn on reads or change the password.
- **Unchanged:** the engine validates every request and builds the card from resolved data only, so a wrong or injected model answer still meets the card, the caps and the keystore password.

### D76. Tags, log and tx move onto the socket; tags travel beside the request (2026-11-12)
- **Choice:** `submit` carries an optional `tags[]` next to `request`, so `docs/PIPELINE-OUTPUT.md` (the contract with the pipeline) doesn't change. The daemon normalises them with `input::name`, defaults to `uncategorized`, and lists tags that don't exist yet on the card as `new_tags`; they are created after the card is approved, before the rows are written. A declined card creates nothing.
- **Why one approval:** the legacy CLI asked a terminal question per unknown tag before the approval screen. The card already is the user's approval, and a tag adds no trust, so it rides on it. The wallet gives the model the existing tag list so it reuses `rent` instead of inventing a new spelling.
- **Queries:** `log` takes `policy-engine log`'s filters (the parsing is shared: `log::filter`), `tx` returns one row and its attachments' names, digests and sizes, never the engine's path, `tags` lists tags with counts, `pending` lists rows still pending. All are behind pipeline reads (D70), like `sql`.
- **Admin:** `tag_remove` hides a tag (past rows keep it). Adding a tag stays a `config` change (D71). In the wallet, `clear pending`, `remove tag` and the plain reads (`history`, `tx`, `tags`, `pending`) are fixed commands that never go to the model, like those of D75.

### D77. One reconcile settles both ledgers by hash, reverts included; clear pending needs the policy password (2026-11-12)
- **Choice:** the daemon records a payment's hash in the history row and the `store.json` entry right after `cast publish`, before waiting for the receipt, and links the two (`LedgerEntry.history_id`). A reconcile pass looks up every pending hash on the current chain once and settles both ledgers from the receipt. It runs at start and every 5 minutes (`try_lock` on `Ctx::busy`, so it skips while a request is open), and before `clear_pending`.
- **Why:** the daemon's pay flow never recorded the hash when the receipt wait timed out, so nothing could settle those rows; and the legacy `reconcile` fixed only the history while `clear-pending` fixed only the store, so the two drifted.
- **Reverts are applied without the password:** a receipt with status 0 is a fact from the chain (whose RPC is already trusted, INADEQUACIES #6), so it settles as `reverted` in both ledgers and stops counting. The legacy `reconcile --accept-reverted` password step is not carried over. No age window either (`--older-than 120`): the pass runs under the busy lock, so no send is in flight.
- **Clear pending:** for each payment still pending, a `confirm`; `yes` marks it not paid in both ledgers (`settle_not_paid` and the history row `abandoned`). That frees cap allowance, so it always needs the policy password, asked once per run and chosen first if none is set (as for `payee_add`, D69). The legacy "paid" choice is dropped: a pending payment already counts toward the cap, and a real one is settled by the next reconcile.
- **Legacy CLI unchanged:** `policy-engine reconcile` and `clear-pending` keep their behaviour for the engine user.

### D78. One prompt, several pipeline outputs: the `sequence` message (2026-11-12)
- **Choice:** `sequence` carries 1 to 8 steps, each a pipeline output with its tags. The daemon runs them in order under the busy lock, each through the same code as `submit`, so every step shows its own prompts (a config `confirm` and the policy password, a payment's card and keystore password). The first step that fails or is declined ends the request; the steps after it don't run, since a later step may depend on an earlier one ("add rahul with a 5 ETH cap, then send him 2 ETH").
- **Why in the engine, not only the wallet:** holding the lock across the steps means no other request lands between "add the payee" and "pay her", and any client (the wallet now, the pipeline later) gets the same behaviour without re-sending the later requests.
- **No shortcut through the steps:** each step is checked against the store as it is when that step starts, so the pay sees the payee the config step just saved, and still meets its caps and its card. The pipeline output format (PIPELINE-OUTPUT.md) doesn't change: a step's `request` is one output.
- **Wallet:** the model answers `{"action":"steps","steps":[...]}` (pay and config actions only); the mock splits a line on `;` or ` then `. Mixing in queries or admin commands is refused.
- **Bound:** 8 steps, so one prompt can't queue unbounded work.

### D79. Attachments travel on the socket and are stored by content after approval (2026-11-12)
- **Choice:** `submit` and each `sequence` step carry `attachments[]` (`filename` and base64 `content`) for a `pay`. The engine checks them (at most 8, a plain name of 1-64 characters, not empty; the type is the extension, not something the client says), lists them on the card as `files` (name, size and the first 12 hex of the SHA-256), and only after approval writes each to `attachments/<sha256>` next to the history database (0600, temp file then rename, stored once per content). Every history row of the payment gets an `attachments` row pointing at it.
- **Why the bytes travel on the socket:** the daemon runs as another user with `ProtectHome=yes`, so it can't read a path in the user's home, and a path would let a client name any file the engine can read.
- **Why on the card:** the user approves what is stored with the payment. The name is limited to plain characters because the card shows it.
- **Size:** everything has to fit the 1 MiB line; the wallet refuses more than 512 KiB in all. A chunked upload would lift that if bigger files are ever needed.
- **The model:** the wallet sends the text of attached `.txt`, `.csv`, `.md` and `.json` files (UTF-8, up to 64 KiB each) to the model with the request, so "pay this invoice" works; other files are named with their size only. This is the D75 test build: with Groq the file text leaves the machine. The engine never shows a path over the socket (`tx` gives name, type, digest and size).
- **Closes** INADEQUACIES #35.

### D80. A payment never creates a tag; the model suggests one and asks (2026-11-12)
- **Choice:** `submit.tags` may only name tags that exist. An unknown one is refused with `unknown_tag` before any prompt. A tag is created only by a `config` `tag_add`, which the user approves like any other config change.
- **The model:** it gets the existing tags. When the user says what a payment is for and a tag fits, it uses it. When none fits, it answers in chat with a suggested name and waits; if the user agrees, it sends a `sequence` (D78): the `tag_add`, then the pay. With no purpose given it sends no tags and the engine files the payment as `uncategorized`.
- **Why:** the model picked or invented tags on its own (it filed rent under a new tag without asking). Creating a tag is the user's choice, so it gets its own approval rather than riding on the payment card.
- **Supersedes** D76's `new_tags` on the card (unknown tags created on approval). The card's `new_tags` field is removed.

### D81. Several payees on the daemon, in the saved batching mode, through the BatchPayer (2026-11-12)
- **Choice:** a daemon `pay` with more than one payee runs in the mode saved in `settings.json` (A, B, B.1, B.2; D46). The decider puts the payments to accounts without code in one `payChunk` call to the payer's BatchPayer; the rest go as plain transfers. One card covers them all, with engine-written `notes`: the mode and its worked example, the batched payees, each separate payment and why.
- **Setup:** the first batch from a wallet shows a deploy card (no payments) and deploys the BatchPayer with the keystore password, then the payments' card follows. The contract address is computed from the payer and the signed nonce, and its code is checked against today's runtime before it is recorded in `batch.json`.
- **Changing the mode:** `batch mode A|B|B.1|B.2` (`admin batch_mode`), always behind the policy password (chosen first if none is set), as D47 has it for `settings`. No switch on the card; the wallet never sends it to the model.
- **Outcomes:** a chunk's payments are read from its logs: the BatchPayer as emitter, the chunk id from the run id. B.2's skipped payments settle not paid; logs that don't add up leave every payment pending, never paid. `reconcile` reads late batches the same way.
- **History:** schema v2 drops `UNIQUE` from `tx_hash` (table rebuilt, rows kept) so a batch's rows share the hash; `tx` returns the others in `same_transaction`; each row gets an even share of the batch's gas.
- **Left out:** EIP-7702 batching (the daemon signs type 2 only; a wallet set to it gets `unsupported`), chunk splitting and the gas profile (100 payees fit one transaction, D50), and the stuck-transaction watchdog (INADEQUACIES #46).
- **Why the BatchPayer only:** its calls are ordinary type 2 transactions the daemon already signs. 7702 needs a new signer for authorizations, which touches the key path.

### D82. Nonces are recorded; "not paid" waits until the nonce is used, and publishing stops at the first failure (2026-11-12)
- **Choice:** each payment's nonce is written to its history row before broadcast. `clear_pending` offers "not paid" only for a payment whose payer's mined nonce has passed it; until then it is counted as waiting and left pending. Entries without a recorded nonce (before this) are offered as before.
- **Why:** a transaction whose nonce is still free can be mined later, or re-broadcast by any node that saw it. Marking it not paid would free cap allowance while the money can still move. Once another transaction has used the nonce, it can never be mined.
- **Gap fix:** the daemon used to carry on after a transaction the node refused, publishing the next one with the following nonce, which then waited forever behind the gap. Now the first transaction that fails to publish stops the run: it is settled not paid if the node doesn't hold it (unknown otherwise), and every later one is settled `not_sent`.

### D83. The daemon's watchdog: stuck payments are asked about, sped up or cancelled on a card (2026-11-12)
- **Choice:** after publishing, the daemon watches each transaction (`daemon::watch::wait`). It counts as stuck after `STUCK_BLOCKS` (3) blocks, when its max fee is under the base fee, or after 60 s with no new block. The request then sends a `stuck` prompt: `wait` (3 more blocks), `speed_up`, `cancel` or `stop` (the rest of the request is not watched; outcomes stay unknown). `speed up <hash>` and `cancel <hash>` (admin `speed_up`, `cancel`) do the same for a payment already left pending. `watchdog on|off` (admin `watchdog`, saved in `store.json` as `watchdog_off`) turns the prompt off; on by default.
- **Speed-up:** the newest signed transaction for the payment is re-priced (`sign::repriced`: only the tip and max fee change) with `multi::send::bump` (both +12.5% at least, the tip at least the node's suggestion, the max fee at least twice the base fee plus the tip) and shown on a card whose notes list the same payees and amounts and the old and new fees. The keystore password signs it. Same nonce, same payees, same amounts, so no policy password.
- **Cancel:** a 0 ETH send to the payer at the same nonce, 21,000 gas, bumped fees, on a card that says the payments are not made if it lands first. A cancel can be bumped again with `cancel`; `speed up` is refused once a cancel was sent (it would re-send the payment).
- **Ledgers:** every broadcast is saved in the history's new `broadcasts` table (`tx_hash`, `first_hash`, `kind` original/speed_up/cancel, the signed raw transaction), history schema v3. Rows and ledger entries keep the first hash until settled; `reconcile` looks up each first hash's broadcasts, newest first, and settles by whichever is mined (the row then gets that hash). A mined cancel settles the payments not paid (history `dropped`, with the cancel's hash and its gas as the only cost; ledger `reverted`, so it stops counting), and the request reports them `cancelled` and sends nothing after them. A settled row carries the gas limit and max fee of the transaction that was mined (read from its saved bytes), not the first one's.
- **Write-ahead (supersedes D77's order):** the hash of a signed transaction is keccak256 of its bytes, so the daemon saves it (both ledgers, and `broadcasts`) before `cast publish`, for originals, speed-ups and cancels alike. If the node says it doesn't hold a refused transaction, the hash is removed again (`forget_hash`, `drop_broadcast`) and the payment is settled not sent; if it can't say, the hash stays and the outcome is unknown. Before, a crash or an unclear publish error between broadcast and recording could leave a mined transaction with no hash, which `clear_pending` could later mark not paid once its nonce was used. Nothing is saved for a card that is declined.
- **Why:** nonces are mined in order (D48), so one underpriced transaction holds up every later payment from the wallet (INADEQUACIES #46, removed). Re-signing the saved bytes rather than rebuilding them means a speed-up can't change who is paid; keeping every hash means a race between the original and its replacement can't leave a payment unsettled.
- **Left out:** marking stuck payments in `pending`, and a wallet panel for them. A failed or declined speed-up or cancel is said on the next `stuck` prompt.

### D84. The wallet's side panel shows the card and the latest payments; prompts stay modal (2026-11-12)
- **Choice:** the `wallet` gives the panel 40% of the body (at least 53 columns, so a card's indented address fits one line) when the panel is on and the terminal is at least 100 columns wide (`panel::MIN_WIDTH`). A card arriving for approval switches the panel to the Card view. The panel has two views: **Card** (the approval card waiting now, or the last one with its request's outcome) and **History** (the latest 20 payments from a `log` query: status coloured, the payments of one batch marked under the first). F2 toggles it, F3 or Tab switches the view, ↑/↓ scroll the history, and `panel on|off|card|history` does the same by typing. On by default.
- **Safety:** every prompt still opens as a modal over everything, so a card waiting for approval can't be hidden by the panel, and passwords are typed only in the modal's masked field, never in the main input. The panel only repeats the card the engine sent (resolved data, D72).
- **History refresh:** on every `ready` (after each request, as for the model's context) and every 30 s, never while a `submit` or `admin` is open (the engine answers `busy` on a connection waiting at a prompt). It is a quiet query: nothing goes to the chat or the model. It needs pipeline reads on (D70); off, the panel says to type `allow reads`.
- **Left out:** opening a payment from the history with Enter (Enter submits the input; `tx <hash>` does it), the mouse, and a narrow-terminal layout (under 100 columns the panel hides and the chat is as before).

### D85. Recurring payments on the daemon: EIP-7702 mandates, signed once, collected by the payee (2026-11-13)
- **Choice:** a `recurring` request on the daemon registers its mandates (one per payee, up to 100) in one transaction on one card, approved with the keystore password once. The payer's account delegates (EIP-7702) to the shared `MandateExecutor` (`policy-engine/contracts/src/MandateExecutor.sol`, CREATE2 salt 0, bytecode embedded and checked against `forge inspect`) and calls `addMandates` on itself. From then on each payee calls `collect(id)` or `collectMany(ids)` from any wallet and receives every cycle due so far, up to `count`. The payer signs nothing per cycle and the daemon sends nothing per cycle.
- **7702 only for recurring:** the daemon never uses 7702 for one-off batches (those go through the BatchPayer, D81). The first mandate transaction is type 4 (authorization plus `addMandates`); later ones are type 2 self-calls. A wallet delegated to the CLI's BatchExecutor is re-delegated (the card says so); a wallet delegated to anything else is refused (`unsupported`). The first mandate on a chain also deploys the MandateExecutor through the CREATE2 deployer, signed on the same card.
- **Signer:** `daemon/sign.rs` signs type 4 in-process: `authorize` signs `keccak256(0x05 || rlp([chain_id, address, nonce]))` with the authorization nonce one past the transaction's (the sender's nonce is used first), `unsigned_7702` builds the transaction, and `sign`, `check`, `priced` and `repriced` accept type 4, so the watchdog (D83) can speed up or cancel a stuck setup. `authorizations` re-reads a signed transaction's authorization, which must name the approved chain, address, nonce and payer. Still no `--private-key` (D74). `pay::approve_with_key` hands the key to a closure once the card is approved, because the authorization can only be signed then.
- **The contract keeps state** (unlike the stateless BatchExecutor): the mandates and how many cycles of each were paid, in one ERC-7201 namespace (`policyengine.mandates.v1`) so it can't collide with storage left by another delegation. Only the account itself (a self-call) adds, pauses, resumes or cancels; only a mandate's payee collects, and only cycles already due, each for the approved amount. Effects come before the single transfer. The schedule maths (`MandateLib.sol`) matches `batch/mandate.rs` `Mandate::due` (days, monthly clamped to the month's end), pinned by the same vectors in both test suites.
- **Caps:** Cedar runs per mandate when it is approved, with the per-payment amount against the tx cap and the mandate's worst week (cycles a 7-day window can hold: daily 7, otherwise 1, at most `count`) plus the payee's week total and what live mandates still owe against the weekly cap. Over a cap needs the policy password, as for a payment. Afterwards the live mandates' uncollected cycles due within a week either side of now are reserved: added to the payee's week total for later payments and mandates and shown in `query caps` (`recurring_reserved_eth`). A collected cycle counts once, through its ledger entry.
- **Lifecycle:** `admin mandate_pause`, `mandate_resume` (`pay_missed`: cycles that fell due while paused stay collectable; otherwise they are skipped for good), `mandate_cancel` and `mandate_revoke` (cancel every mandate, then a type 4 authorization to the zero address removes the delegation; two transactions on one card). Each is a card and the keystore password, and goes through `broadcasts` and the watchdog. `query mandates` lists them with their state on chain.
- **Why payee-collected:** the user wanted one signature for the whole schedule. With 7702 the payer's code can enforce the schedule itself, so a payee pulling what is due needs no off-chain signer and no deposit. The other option, a BatchPayer funded in advance and run by a daemon-held executor key, is the next commit (PLAN-daemon-recurring.md).
- **Replaces** the daemon's answer to `recurring`, which was `unsupported`. The CLI's `batch` commands are unchanged.

### D86. How collected cycles are logged (2026-11-13)
- **Choice:** the chain is the record. `recurring::scan` (run by every reconcile: at start, every 5 minutes, `clear_pending`, and after each mandate request) reads the payer's `MandateAdded`, `MandateChanged` and `CyclePaid` logs since the block in `meta` `mandate_scan:<chain>:<payer>` (set before the first mandate transaction is broadcast) and writes:
  - `mandates`: one row per mandate (schedule, status, `request_sha256`, approver, `created_tx_hash`), from `MandateAdded`. The request's hash, approver and per-mandate override flag are saved under `meta` `mandate_tx:<first hash>` before broadcast, so a setup whose receipt the request never saw is still logged with them.
  - `mandate_events`: `created`, `paused`, `resumed`, `cancelled` and `revoked`, with the transaction's hash and gas, and the approver.
  - Per `CyclePaid` (the contract emits one per cycle): a `transactions` row with `schedule_id` (the mandate id), `cycle`, `due_at`, status `sent`, `approval_decision` `auto`, the mandate's approver, the block's time as `occurred_at`, no gas (the payee paid it) and no nonce, so it is never pending and `clear_pending` and the watchdog never see it. Several cycles collected in one transaction share its hash, as a batch's payments do (D81). And a settled ledger entry linked by `historyId`, dated at the cycle's **due date**, so a late or catch-up collect counts in the week it was due rather than piling into one week.
- **Idempotent:** the history row's id is `cycle-<chain>-<payer>-<mandate>-<cycle>` and `ux_cycle` is unique on `(chain_id, payer_address, schedule_id, cycle)`; the ledger entry is added only if none has that `historyId`. Reading the same logs again (a restart, a reset scan) changes nothing.
- **History schema v4:** `transactions` gains `cycle` and `due_at` (`ALTER TABLE`, applied after every older migration, so the v1 → v2 copy keeps its column list), plus the `mandates` and `mandate_events` tables. Both are readable by `query sql`, and `query schema`'s notes describe them. `TxRow` gains `mandate` (`<payee> #<id>`) and `cycle` (`3/12`), shown by `log`, `tx` and the wallet's history (`recurring: ...`).


### D87. Recurring payments paid from a deposit by the engine (`method: "batch_payer"`) (2026-11-13)
- **Choice:** a `recurring` request may carry `method`: `"7702"` (the default, D85: the payee collects) or `"batch_payer"`: the payer's own `RecurringPayer` contract (`policy-engine/contracts/src/RecurringPayer.sol`, bytecode embedded and checked against `forge inspect`) holds a deposit and the mandates, and the engine's executor key (D88) calls `runDue(ids)` for every mandate with a cycle due. Nobody approves a cycle; the payee does nothing.
- **One card, one signature:** the first time, one transaction deploys the RecurringPayer with the mandates and the deposit (the constructor registers them), and a second sends the executor its gas budget. Later requests call `addMandates` with the deposit (and `setExecutor` if the contract names another key). Payees with code are refused: the executor pays with the 2300-gas stipend only, as the BatchPayer does.
- **Deposit:** `deposit_cycles` absent deposits the whole schedule; a number deposits that many cycles per payee now. The deposit is one pool. `admin recurring_fund` tops it up (and/or the executor's gas), `admin recurring_withdraw` takes it back (all, or an amount; `sweep_gas` also returns the executor's gas money). The owner can always withdraw; cycles the deposit no longer covers are reported, not skipped.
- **The run:** `runDue` pays each listed mandate's due cycles, emitting one `CyclePaid` per cycle (D86's logging, unchanged). A cycle the deposit can't cover, or a payee refusing the ETH, emits `CycleUnpaid` and stops that mandate for this run; the run never reverts for it. Paused or cancelled mandates are skipped.
- **Knobs** (`batch_payer` only, stored per mandate on chain): `align_days` (0 to 31) pays a cycle up to that many days early so nearby cycles share a run; `skip_missed` pays only the latest of the cycles overdue at a run and skips the rest for good (`CyclesSkipped`). Same meaning as the CLI's `--align-days` and `--skip-missed`. The block share is not exposed: runs use the CLI's 25%.
- **Ids:** RecurringPayer numbers its mandates from 1 000 001, so a wallet's 7702 and deposit mandates never share an id and `mandate_pause`, `mandate_resume` and `mandate_cancel` find either by id. For a deposit mandate they call the contract instead of the wallet.
- **Why:** the user wanted both methods, chosen per request. A deposit and an engine-side signer pay payees who would never collect, at the cost of locking the money up front and of a key the engine holds (D88).

### D88. The executor key and the scheduler (2026-11-13)
- **Key:** the only key the engine creates. One Foundry keystore per payer at `executors/<wallet>.json` beside the store (directory 0700, files 0600), made by `sign::new_keystore` from `/dev/urandom` (scrypt n = 2^13, r = 8, p = 1, as Foundry). All are encrypted with one random password in `executors/password` (0600), so the daemon can sign unattended. It is decrypted only inside the daemon, for a run or a sweep, and wiped when the call returns. It holds gas money only. This is an exception to D74 (only the user's typed password decrypts a key), limited by the contract: the executor can only call `runDue`.
- **Rotation:** `admin recurring_rotate` makes a new key; the payer signs `setExecutor(new)` on a card, then the old key sends its gas money to the new one. The old keystore is kept as `<wallet>.retired-<old>.json`.
- **Scheduler:** reconcile (every 5 minutes, `clear_pending`) calls `autopay::tick` before the log scan. For each wallet with a RecurringPayer (`meta` `rp:<chain>:<wallet>`) it asks the contract `dueNow(id)` for each active mandate, and runs the ones the deposit covers. Runs are split so each one's `eth_estimateGas` fits the CLI's limit (`plan::limits` at 25% of the block, from the saved gas profile or the bundled one; `admin calibrate` re-measures it on an anvil fork).
- **Executor transactions** are type 2, signed in-process and recorded in `meta` `rp_run:<chain>:<wallet>` before they are sent. They are not in `broadcasts` and the watchdog never asks about them: there is no one to ask. A run unmined after 10 minutes is re-signed at the same nonce with fees 25% higher; while one is in flight no new run is sent. A mined run is logged as a `run` row in `mandate_events` (mandate id 0) with its gas.
- **Short deposit:** a mandate whose next cycle the deposit can't cover is still sent once a day (and whenever the deposit changes), so the contract logs `CycleUnpaid` (an `unpaid` row), but not every 5 minutes at the executor's expense. `query mandates` adds `deposits`: per wallet the deposit, what is still owed, the executor and its gas money, and warnings when either won't cover what is left.
- **Gas budget at setup:** 21 000 per run (distinct due days of the deposited cycles) plus 60 000 per cycle (measured 52 680 for one cycle, 9 862 per extra one, `test_run_gas`), plus account-creation state gas for new payees under EIP-8037, at today's max fee, less what the executor already holds.

### D89. History schema v5 (2026-11-13)
- **Choice:** `mandates` gains `contract_address` (the RecurringPayer, NULL for a 7702 mandate). `mandate_events` is rebuilt (copy, drop, rename) to allow the kinds `run`, `unpaid`, `deposit`, `withdraw` and `executor` and to add `amount_wei`; rows about the whole contract have `mandate_id` 0. A deposit mandate's rows are logged under the wallet's address (`payer_address`), the contract's logs being mapped back through `meta` `rp:`. Applied after v4, in its own transaction.

### D90. Fixes for the daemon pentest (BUG-01 to BUG-12, `policy-engine-daemon-pentest`) (2026-11-13)
- **Choice:** the attacker model is the pentest's: any `pe-clients` process can open the socket and answer its own prompts (INADEQUACIES #41). Every bug was reproduced on `d5b3546` before fixing and re-tested after (`exploits/retest_fixes.py` on `policy-engine-daemon-pentest-fixes`, all 12 held).
- **The first policy password is set outside the socket (BUG-12).** The daemon never creates one: `password_set` only changes it, and everything that needs it answers `no_password` while none is set. `setup-engine-user.sh` runs `policy-engine password set` as the engine user at a terminal, and `demo.sh` runs it before starting the daemon. Supersedes the `create` path of D69/D72 (whoever asked first owned the password).
- **Wrong guesses back off across requests and restarts (BUG-04).** Counted per kind (policy, keystore) in `tries.json` next to the store, not in `store.json`, so a request that saves an older copy of the store can't reset it. After 3 wrong in a row: 30 s, doubling per further wrong guess, at most 15 minutes (`locked`); a right guess resets. A capped backoff rather than a hard lockout, so a hostile client can delay the user but never lock them out until a manual reset.
- **Password-gated:** `payer_add` (BUG-09; it writes to the engine's disk and store) and `watchdog off` (BUG-10; it hides stuck payments). `watchdog on` stays free, and `ready.watchdog` shows the setting.
- **Bounds:** scrypt parameters `r ≤ 32`, `p ≤ 8`, `128·r·n ≤ 256 MiB` before scrypt runs (BUG-01); keystores at most 8 KiB and 32 wallets (BUG-09); `query sql` one at a time, values at most 16 KiB (`SQLITE_LIMIT_LENGTH`; dropping `printf` alone wouldn't do, a recursive `||` builds the same string), answers at most 256 KiB of rows (BUG-02); 32 connections, a fallible spawn, one descriptor per connection (BUG-03); `accept` errors back off 100 ms to 1 s and are logged once (BUG-05); a 10 s write timeout after which the connection, its request and the lock are released (BUG-08); request ids `[A-Za-z0-9_.:-]{1,64}` (BUG-06). The systemd unit adds `MemoryMax`, `TasksMax` and `LimitNOFILE` behind them.
- **Fixed in place:** `count(*)` reads (the authorizer gets no database name for a column-less read; `ATTACH` is denied, so it is main's) (BUG-07); a non-ASCII `since`/`until` is refused, not a panic (BUG-11).
- **Left out:** a per-client budget (all clients share one uid), and refusing the 33rd connection with a message (it is closed). INADEQUACIES #54.

### D91. One intent registry, metadata IDs, timestamps and tags on the card (`policy-engine-daemon-intents`) (2026-11-13)
- **Choice:** every pipeline request, actions and reads alike, is a `submit` with an `intent` from one closed registry ([../PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) section 3). Intents the engine can't run yet (`swap`, `mandate`, `deposit`, `tx_control`, `network`, `rate`, non-ETH `assets`, tags on `recurring`, four `config` changes) are **Parsed**: validated in full, recorded, and answered `done` code `unsupported` with `data: {intent}`. When one is built, only the engine changes; the pipeline already emits it.
- **Named fields vs meta:** a value the engine acts on or the card shows is a named field; anything else goes in `meta`, numeric IDs 100-999 in classes like HTTP status codes (PIPELINE-OUTPUT section 9). Unknown in-range IDs are accepted and stored, never acted on. A meta value the engine starts to need is promoted to a named field and its ID retired. Each ID has a trust level: `user` (the prompt or the P-LLM's program, CaMeL) may go back to the model through `query recent`; `derived` (Q-LLM, documents, web) never does. Limits: 32 entries, 8 KiB per string, lists of 16 scalars, 32 KiB in all; null and objects refused.
- **`requested_at`** is a required envelope field (unix seconds of the prompt). Over 600 s old or 60 s ahead: `stale`. Required now without an intent version because the pipeline isn't merged (I1); this pass is the contract freeze.
- **History schema v6:** `requests`, `request_meta`, `payee_tags`, and `transactions.block_time` and `settled_at`. The `requests` row is written for every submit, reads and refusals included; `decided_at` is when the user answered the card. Existing cycle rows get `block_time = occurred_at` (their `occurred_at` already is the block time).
- **Tags on the card:** `submit.tags` is removed; `pay` and `recurring` take an optional `tags[]` of suggestions. The card's default is the payee's linked tag, else the suggestion (new if it doesn't exist), else `uncategorized`; the user can change any payment's tag and link the payee on the card (`Answer::Approve { secret, tags }`). New tags and links are written after approval only. This supersedes D80's "only `config` `tag_add` creates a tag" for payments: the user creates it on the card. `config` gains `tag_link` and `tag_unlink`.
- **Reads:** `status` (sections, balances, cap left), `history` (`query log`), `insight` (`query sql`), and `query context` (names only, the model's grounding) and `query recent` (prompts and `user` meta; `results: true` is `unsupported` until local inference or zkAPI billing). Reads skip the busy lock and keep the pipeline-reads gate.
- **Why:** each feature used to need a pipeline change and an engine change together. With the registry fixed and meta open, the pipeline's side of a new feature is done once, and the engine can be built and turned on later. Rates and swaps are planned on Uniswap v3 on Sepolia read through `cast call` (no API key); other networks answer `unsupported`.

### D92. Networks pinned in code, RPC providers in the store (`policy-engine-daemon-networks`) (2026-11-13)
- **Choice:** the engine reaches four pinned test networks, `sepolia` (11155111), `ephemery`, `hoodi` (560048) and `anvil` (31337, development only), in `cast::PINS`. RPC providers are user data: `store.json` `rpcs: [{network, name, url}]` (at most 32) and `active: {network, rpc: {<network>: <provider>}}`. Presets are built in and can't be removed. A provider's `eth_chainId` must match its pin when it is added, when it is switched to and before every send, so no provider can move the wallet to an unpinned chain (mainnet included).
- **Ephemery:** its chain ID is 39438000 + the iteration, new at each ~28-day reset (iteration 165 = 39438165, ephemery.dev `latestInfo.php`; 166 = 39438166, `ephemery-testnet/ephemery-genesis` `values.env`, both read 2026-11-13; [ephemery-resources](https://github.com/ephemery-testnet/ephemery-resources) gives the 28-day period). The pin is the range 39438165..=39438999, from the iteration current today, and the ID in use is read from the provider at the start of each request. Presets: `https://rpc.ephemery.dev` and `https://otter.bordel.wtf/erigon` (listed in ephemery-resources); both answered `eth_chainId` on 2026-11-13, and both are community nodes that may be down. Our own node is added by the user as a provider. Hoodi's preset is publicnode (answered 560048 on 2026-11-13).
- **Socket ops** (`admin`): `network_use {network}` and `rpc_use {network?, name}` take no password (switching to a pinned, checked chain adds no trust); `rpc_add {network, name, url}` takes the policy password, asked before the daemon calls the URL, so no client can make the daemon reach an arbitrary URL without it; `rpc_remove {network?, name}` takes none. A refused or unreachable provider is `bad_rpc`. `ready` gains `rpc` and `networks`. The functions in `daemon/net.rs` (`use_network`, `use_rpc`, `add_rpc`, `remove_rpc`) take no prompt but `add_rpc`'s password, for the `network` intent to call after its confirm.
- **Per request:** `Ctx::request()` resolves the active network once at the start of each request, under the `busy` lock for state changes, and the request runs on that `Ctx`, so a switch never lands mid-request. Network ops run on the shared `Ctx`, so a provider that is down never blocks switching away from it.
- **Startup:** `--network` and `POLICY_RPC_URL` give the starting network and its URL (listed as provider `startup` when it isn't a preset). They hold until the user picks a network; then the store's `active` wins across restarts. An explicit sepolia pick also wins over `POLICY_RPC_URL`.
- **Background:** the 5-minute settling pass (reconcile, deposit runs, mandate scan) serves the active network plus every network with a pending ledger entry or a recurring contract or scan, each through its own provider; `speed_up`/`cancel` find a payment's network the same way.
- **Resets:** setups are kept per chain ID or found by code on chain, so an Ephemery reset makes the engine deploy BatchPayer, MandateExecutor and RecurringPayer afresh; old mandates stay as history. Weekly caps stay per chain ID (user decision), recorded as INADEQUACIES #56.
- **Secrets:** URLs live only in `store.json` (0600, never committed); messages, errors, `Debug` and the wallet's echo of `rpc add` show only `scheme://host[:port]`, and `rpc` commands never go to the model. Calibration forks the network's first preset, never a user's provider, because anvil's `--fork-url` is in argv.
- **The `network` intent** (after D91 merged): `use` and `remove_rpc` ask a confirm whose lines name the pin and a provider the engine found, never the model's text; `add_rpc` goes straight to the policy password, which shows the redacted URL. It runs on the shared `Ctx` like the admin ops, and is refused as a `sequence` step so later steps never run on a network the sequence switched away from. `status` `settings` and `query context` name the provider (`net::rpc_name`, found by URL), and `context` lists every network's providers. The wallet's model is told to leave `rpc add` to the user, since the URL may hold an API key.
- **Why:** the user wants to run on Ephemery through our own node among other providers, and to switch provider and chain easily, testnets only.

### D93. Socket access: a setgid `wallet`, or dev mode (`policy-engine-daemon-access`) (2026-11-13)
- **Choice:** two access modes, kept in `store.json` as `accessMode` (`dev`, the default and omitted, or `setgid`). It is set only by `policy-engine access-mode <dev|setgid>`, run as the engine user, which `setup-engine-user.sh --mode` does as root; no socket message changes it.
  - **`dev`** (as since D72): the login is in `pe-clients`, so anything the user runs can open the socket. `query` answers only after `allow reads` (D70). Needed while developing: every `cargo build` makes a wallet without the setgid bit.
  - **`setgid`**: `/usr/local/bin/wallet` is `root:pe-clients` mode `2750` with an ACL giving the login `r-x`, and the login leaves `pe-clients`. Only that binary, run by that user (and root), can connect. `query` answers without `allow reads` (`query::reads_allowed`), since the reads go to the wallet's own code, not to anything the user runs.
- **The wallet drops the group right after connecting** (`setresgid(real, real, real)`, `wallet/src/main.rs` `drop_group`). Files the user names (`attach`, `add wallet`) are then read, and children (`curl` for Groq) run, with the user's own groups, so the wallet can't be used to reach what `pe-clients` can and the user can't. The connected socket keeps working. Nothing the wallet starts inherits the group; a pipeline launched later (I40) either talks through the wallet or is handed the connected socket (pipeline I41).
- **The pipeline is root-owned under `/opt/ef-pipeline`** (code and venv; the script creates the directory and on every run makes everything in it `root:root` and not group- or other-writable). The pipeline runs as the user, never as root. Root owning its files means nothing the user runs, the pipeline included, can rewrite it; a pipeline the user could edit would make any grant to it a grant to whatever edited it. The launcher's own checks (`python -I`, a cleared environment, a root-owned path) are pipeline I41.
- **Approver:** still the peer's login. `SO_PEERCRED` reports the effective uid and gid at `connect`; a setgid binary changes the gid only, so the uid, and `approver`, stay the user's.
- **The script** takes `--mode dev|setgid`; without it, it keeps the installed mode (`wallet` has the setgid bit or not), so a re-run after a build never switches by accident. Each mode undoes the other: `setgid` removes the login from the group, installs the setgid wallet, then opens reads; `dev` closes reads first, then installs a plain wallet and adds the login back.
- **What reads report:** `ready.pipeline_reads` and `status` `settings.pipeline_reads` say whether reads answer (`Data::reads_open`), so they are true in `setgid` mode whatever the stored flag; `settings.access_mode` names the mode (I42, fixed after D91 merged).
- **Why an ACL, not mode `2755`:** with `2755` every account on the machine could run the wallet and connect, with reads open. The ACL keeps the socket to the one user `dev` mode allowed. It needs `setfacl` (the `acl` package).
- **Not done:** the engine can't check which mode is really installed; `accessMode` is what root said. Sessions started before the switch keep `pe-clients` until logout (INADEQUACIES #41).

### D94. The pipeline runs behind a front end, never on the socket (`policy-engine-daemon-access`) (2026-11-13)
- **Choice:** only front ends hold an `engine.sock` connection: the terminal `wallet` today, and later the extension's native-messaging bridge. The real pipeline is a helper process the front end starts (`python -I`, pipeline I41) and talks to over its stdin and stdout in JSON lines. It returns requests (`submit`, `parts`, `sequence`, chat). A question it needs answered mid-plan (`query context`, `query schema`) goes to the front end as a `query` line, and the front end forwards it as opaque JSON and returns the `done`, so a new query kind needs no front-end change. The front end may refuse a query (for example raw history rows). The pipeline never holds `pe-clients`. This settles I40 and the open choice in pipeline I41 (c), and supersedes D93's "or is handed the connected socket".
- **Rejected:** the pipeline connecting itself, with the engine routing its cards and password prompts to the wallet's connection (an approver role). It would let a pipeline run with no front end open, but cards could arrive that the user never asked for, the approver check becomes a single point of bypass in the prompt code, and the pipeline would need its own system user and group. Also rejected: handing the pipeline the connected socket, which gives it the prompts and so the keystore password.
- **Why:** every card follows something the user typed into the front end that draws it, passwords are typed only there, the engine needs no change, and the pipeline team works in Python against a line protocol. The pipeline still runs as the user, so it needs a sandbox (pipeline INADEQUACIES 4).

### D95. Payment summaries from fixed templates (`policy-engine-daemon-intents`) (2026-11-14)
- **Choice:** the engine writes each payment's `summary` (`log::summary`) from a template per status, with placeholders for the amount, payee, wallet, network, tags and recurring cycle, and for a sent payment the weekly cap left. It goes in `done.data.txs[]` and on every history row (ENGINE-SOCKET "Summaries").
- **Why:** a sentence the user can read after a payment and in history, with no model in the loop: nothing an LLM wrote reaches the user as fact, and every front end (the wallet, the extension later) shows the same words.

*D96-D101 are reserved by the archived branch `archived-policy-engine-daemon-intents-remaining` (PR #36) and are not in effect.*

### D102. Payment requests: create, then mark paid or cancel by hand (`policy-engine-daemon-intents-request`) (2026-11-14)
- **Choice:** the `request` intent (PIPELINE-OUTPUT 3.6) asks someone to pay the user. A create shows a confirm built from the store (wallet and counterparty resolved, never the payload's text), stores a `payment_requests` row (history schema v7) and answers an EIP-681 link, `ethereum:<wallet>@<chain id>?value=<wei>`. Nothing is signed, so no password is asked. The request stays `pending` until the user closes it: `action: "mark_paid"` or `"cancel"` with the request's `id`, each on a confirm naming the request, sets `paid` or `cancelled` and `settled_at`. The engine doesn't check the chain. Requests are read through `status` section `requests`, `insight` (`payment_requests` is readable) and, as labels, `query context`. ETH only; another asset is `unsupported`.
- **Why:** finding the payment on chain isn't feasible yet. ETH transfers emit no logs, so plain JSON-RPC can only find one by reading every block (one call per block, and it still misses payments made through contracts); a trace API or an indexer is a dependency the project doesn't take now. Marking by hand keeps the feature useful and the engine honest about what it knows (INADEQUACIES #59). Mark paid and cancel are `action`s on the same intent, as for `mandate` and `deposit`, because `config` changes only edit the store. A block scan was built and dropped on this branch before it merged. Schema v7 and these numbers are taken first; `policy-engine-daemon-intents-remaining` (PR #36), paused, moves its migration to v8 when it resumes (I43).

### D103. Receipts, node errors and the engine's answers are kept (`policy-engine-daemon-features`) (2026-11-15)
- **Choice:** history schema v8 adds three tables. `receipts` keeps each receipt's JSON as the node or cast printed it, by hash: payments and batches (saved when the row settles, `Writer::settle`), speed-ups and cancels, the BatchPayer deploy, mandate transactions and executor runs. `node_errors` keeps what the node said when `cast publish` failed (`daemon::publish`), with the hash, the run and the stage (`payment`, `recurring`, `speed_up`, `cancel`, `executor_run`, `batch_payer_deploy`), scrubbed of the provider URL's secrets like every cast error. `responses` keeps every `done` sent for a `submit`, `sequence` or `admin` message (`daemon::respond`): the client's id, the kind, the `requests.run_id`s it ran, the peer, `ok`, the code, the message (at most 8 KiB) and `data` (dropped and marked `truncated` over 64 KiB).
- **Readable, not raw:** receipts and errors reach the user as sentences the engine writes from fixed templates (`log::receipt_lines`, `log::error_line`): the outcome and block, gas used, price and fee, from and to, a created contract, the transaction kind and log count. `query tx` and `log --tx` carry them as `receipt` and `node_errors`; the raw JSON stays in the tables, readable through `insight`. A new read, `query responses` (newest first, no `data`), and the wallet's `responses` command list the engine's answers.
- **Not recorded:** answers to `query` messages (the pipeline's grounding reads, sent with every prompt, would fill the table and are answered the same way again on demand), `hello`, and lines refused as `bad_message`. The legacy CLI's sends (`policy-engine run`, `batch run`) keep their receipts only through `Writer::settle`, and their broadcast errors only on stderr.
- **Refused broadcasts:** a payment the node refused loses its hash (it never existed on chain), so `query tx` and `log --tx` also find an `abandoned` row through the node error recorded under that hash for its run. The `not_sent` answer ends with what the node said (`the node refused <hash>: ...`), so the user sees why at once and `responses` keeps it.
- **A log, never a gate:** a receipt, node error or response that can't be written is printed to stderr and the request goes on (`Writer::save_receipt`, `daemon::respond`). A payment that settled stays settled, and a BatchPayer deploy still records its address.
- **Schema v8:** v7 is D102's `payment_requests`, merged first. D102 had set v8 aside for `policy-engine-daemon-intents-remaining` (I43); this branch merged before it, so that branch moves to v9 (I44).
- **Shared file:** `types.rs` gains `Receipt.raw`; the other branch owners need to be told.
- **Why:** the user asked for transaction responses to be logged: what the chain answered and what the engine told the client, so a payment's outcome can be audited after the fact without re-reading the chain, and a refused broadcast leaves a record of why.

### D104. Policy passwords of 4 characters, hashed with a pepper (`policy-engine-daemon-features`) (2026-11-15)
- **Choice:** the policy password needs at least 4 characters (was 8), in the CLI's `password set`, the daemon's `new_password` and the wallet. Its hash is peppered: Argon2id's secret input is 32 random bytes in `pepper`, a 0600 file next to the store, created exclusively by the first `password::hash`. The hash is stored as `pepper1:<PHC>`, so the engine never guesses which kind it holds and an older binary fails closed on it. `password::verify` never creates a pepper; a peppered hash whose pepper is missing matches nothing.
- **Migration:** a bare PHC string (a hash from before D104) still verifies (`Verified::Legacy`). The daemon's `policy_password` then sets a peppered hash in `store.data`, saved with the request's next store save; it doesn't save on its own, so a request that stops later never writes a half-changed store. The legacy CLI accepts a legacy hash without upgrading it.
- **A pepper that can't be read is an error, not a wrong guess:** `verify` fails when the pepper is missing, the wrong size or unreadable, so typing the right password then never adds to the backoff. The pepper is written whole under a temporary name and hard-linked into place, so a crash never leaves a short file and a second writer reads the first one's pepper instead of failing or replacing it.
- **The backoff is unchanged** (D90: 3 free guesses, then 30 s doubling to 15 minutes, about 96 guesses a day), kept over the 15 s to 5 minutes the user first described, which would allow about 300 a day.
- **Alternatives considered:** an engine-generated passphrase of 3 to 4 words (about 40 bits, but the user can't choose it); a 4-character PIN plus a TOTP code from a phone app (nothing more to remember, but needs a phone and a TOTP secret kept next to the hash); a systemd credential for the pepper (stronger at rest, but demo.sh and dev mode would need a file anyway). The user chose the PIN with a pepper file.
- **What it protects:** a copy of `store.json` alone (a backup, a leaked file) can no longer be guessed against offline, which a 4-character password would not survive. It does not protect against online guessing through the socket (INADEQUACIES #61) or against someone who can read the engine's state directory.
- **Why:** the user wants a password that is no burden to remember. A short one is acceptable only with the online backoff and the offline pepper together.

### D105. Adding a wallet from a prompt (`policy-engine-daemon-features`) (2026-11-15)
- **Choice:** a new intent, `wallet`, with `action` (`add`, the only one) and `name`, and nothing else. It is Live, and leaves the "never intents" list (PIPELINE-OUTPUT section 3); the typed `add wallet <name> <file>` stays as it was. It shows a `confirm`, then asks the policy password (adding a wallet writes to the engine's disk and store, BUG-09).
- **Add:** the engine sends `prompt.keystore_file`; the client lets the user pick the Foundry keystore (the wallet lists `~/.foundry/keystores` and takes a number or a path) and answers `keystore` with its JSON, still encrypted. The existing `payer_add` checks then run: the keystore password proves the address, and a known address or name is `exists`.
- **Why the request carries only the name:** PIPELINE-OUTPUT section 7 forbids keystore paths and passwords in an intent. A model-chosen path could point the engine at the wrong file, so the file comes from the user's own pick on an engine prompt; the request with a `keystore` field is refused as an unknown field.
- **No `create`:** a `create` action, where the engine made a new key and kept it only in its own keystore, encrypted with a password the user chose, was built on this branch and dropped in review. The key would have had no seed phrase and no copy outside the engine, so losing the engine's state (`scripts/demo.sh` deletes its state directory on exit, `demo.sh sepolia` included; a reinstall; a forgotten password) would lose the wallet and its funds. Exporting the keystore or showing a seed phrase was not worth building now. A user who wants a new key makes it with `cast wallet new`, which leaves them their own copy, and adds it. `action: "create"` is refused as `bad_request`. The engine still makes the executor key (D88), which holds gas money only.
- **Shared files:** `types.rs` (`Declared::Wallet`) and the proto (`Prompt::KeystoreFile`, `Answer::Keystore`); the other branch owners need to be told. The pipeline must emit the intent (pipeline I43).
- **Why:** the user asked to add a wallet from a natural-language prompt, which wasn't supported.

### D106. ENS names as payees, looked up on Sepolia only (`policy-engine-daemon-features`) (2026-11-15)
- **Choice:** a payee written with a dot is an ENS name (`PayeeRef::Ens`). Only ASCII `.eth` names are accepted (`ens::name`: lowercase `[a-z0-9-]` labels, 1-63 each, no `-` at either end): no Unicode means no look-alike names and no ENSIP-15 normalisation; the user asked for this limit to be recorded (INADEQUACIES #63).
- **Looking up:** only on Sepolia (chain ID 11155111), the one pinned network with ENS, through the request's provider: `cast resolve-name`, then `cast lookup-address` on the result. A name with no address, or the zero address, is refused. On Hoodi, Ephemery or anvil an unsaved name is `unsupported`: a name is never resolved on one chain to pay on another. The legacy CLI never looks names up.
- **The reverse check:** the card says whether the address's primary name is the same name, another name (a warning, shown only if that name passes the same rules), or not set. It is a hint, not a gate: the user decides on the card.
- **Saving:** `config` `payee_add` takes `ens` instead of `address` (exactly one); `name` may then be left out and is the first label. The daemon resolves it before the confirm and saves the address with the name (`Payee.ens`). The address is kept: a saved ENS payee is never looked up again, on any network, so a later change of the name's owner or record can't move a payment (INADEQUACIES #64). A looked-up address that is already a saved payee's pays that payee, with its caps.
- **A failed lookup** (an unregistered name, a provider that fails) answers one engine sentence, `<name> could not be looked up on Sepolia ENS: it may not be registered, or the provider failed`; cast's own error, revert data included, goes to the daemon's log.
- **Ids and names:** a mandate for an ENS payee is keyed by the name itself (`alice.eth`): payee names never hold a dot and address ids start `addr-`, so none collide. A `payee_add` with `ens` and no `name` whose first label is over 32 characters is refused with a request to give a name.
- **On the card:** engine-written lines first in `notes[]` (`ens::Resolved::line`), so the card's shape (`CardPayment`) didn't change.
- **Shared files:** `types.rs` (`PayeeRef::Ens`, `ConfigChange::PayeeAddEns`, `PayeeAdd.ens`), `store.rs` (`Payee.ens`), `cast.rs` (`resolve_name`, `lookup_address`), `lib.rs` (`ens`); the other branch owners need to be told. The pipeline may emit ENS names (pipeline I44).
- **Why:** the user asked for ENS names to be resolved, chose to look them up on Sepolia only and refuse elsewhere, and to save ENS payees under their own label with the address fixed at save time.

### D107. Fixes for the second daemon pentest (BUG-01 to BUG-04 of `tests/bugs.md` on `policy-engine-daemon-pentest`, `policy-engine-daemon-pentest-fixesV2`) (2026-11-15)
- **Choice:** every bug in `tests/bugs.md` is fixed and its re-test in that branch's `tests/` passes (`bug_01`, `bug_03`, `bug_04` in `cargo test`; `bug_02` with `--ignored`).
- **`align_days` counts in the weekly cap (BUG-01).** A RecurringPayer run pays every cycle due up to `alignDays` ahead, so one week can hold the cycles due in `7 + align_days` days. `worst_week(every, count, align_days)` counts that window (months at least 28 days apart), so the card shows the real worst week and asks the policy password when it is over the cap. History schema v9 adds `mandates.align_days`; the mandate scan reads it from the contract (`terms(id)`), and `reserved` counts a live mandate's cycles up to `now + 7 days + align_days`. Unknown terms (a pre-v9 batch_payer row, or a failed `terms` call) count as 31, which only errs toward refusing. **Rejected:** refusing `align_days > 0` for a payee with a weekly cap: safe, but it drops the gas saving `align_days` exists for (fewer executor runs, D87) for exactly the payees the user capped.
- **A prompt has an absolute deadline (BUG-02).** `Conn::ask` fixes `deadline = now + 600 s` once, and the connection's reader sets the read timeout to the time left before every `read`, so neither keep-alive lines nor a line trickled byte by byte extend it. Lines already buffered are not read past it. Holding the lock at a prompt is bounded at 10 minutes again, as INADEQUACIES #54 states.
- **Refusals write no metadata (BUG-03).** The `stale` check, an attachment off a `pay`, and the pipeline-reads gate for `status`/`history`/`insight` run before anything is written, so those refusals leave no row. Metadata is written by `finish_request`, and only for a request that ended `ok`; any other request keeps just its `requests` row. **Cost:** `query recent` no longer shows the prompt of an `unsupported`, declined or failed request. **Left out:** retention on `requests` and a per-connection submit rate limit. Requests that end `ok` (reads while pipeline reads are on, approved payments) still store up to 32 KiB each with no bound.
- **Derived metadata is stored apart (BUG-04).** `request_meta` now holds only the `user` ids (`query::USER_META`); every other id goes to `request_meta_derived`, which is not in the SQL sandbox's `TABLES`. v9 moves existing derived rows. **Rejected:** a `request_meta_user` view with an authorizer rule allowing `request_meta` reads only through it: SQLite reports a CTE as the accessor too, so `WITH request_meta_user AS (SELECT * FROM request_meta) ...` read the table (caught by the unit test). Nulling `request_meta.value` would hide the user's own prompt as well.
- **Schema v9:** v7 and v8 are D102's and D103's, merged first. I44 had moved `policy-engine-daemon-intents-remaining` (now archived as `archived-policy-engine-daemon-intents-remaining`) to v9; this branch takes v9, so that branch moves to v10 if it resumes (I45).

### D108. Meta IDs 405, 601, 604, 605 for document provenance and safety (pipeline branch `f010103_pllm_interpreter`) (2026-11-14)

- **Choice:** four new IDs in PIPELINE-OUTPUT section 9 (rows and 9.1): 405 source lines of each document value with its reliability, 601 the least reliable of them, 604 the injection safety level, 605 the document risk score. 600 now holds the pipeline's injection score R (1.0 if a line was flagged, else the highest chunk score). All `derived` trust; the engine stores them and acts on none.
- **Reason:** documents can now be read from lines OCR could not confirm (`reliable_unverified`) or that only OCR read (`unreliable_unverified`); the user should be able to check those lines before approving, and the engine owns the approval card (ISSUES I41). Unknown IDs in range are already accepted, so no engine change is needed to store them.
- **Numbering:** D92 and D93 are used on `policy-engine-daemon-networks` and `policy-engine-daemon-access`.
- **What the engine owners need to do:** [HANDOFF-DOCUMENT-PROVENANCE.md](../HANDOFF-DOCUMENT-PROVENANCE.md).

### D109. The wallet ↔ pipeline protocol, model settings and sandbox (`MVP`) (2026-11-16)
- **Choice:** D94's helper process gets a written contract, `docs/PIPELINE-STDIO.md`. The wallet starts one pipeline child per run, sends it `hello` (model settings and the engine's `ready`), `turn`s with typed and pasted segments, `attach`, `safety`, `ping` and `note`; the child answers with `ui` lines (say, show, confirm, choose, fallback), relayed `query` lines (`context`, `schema`, `recent` only) and a `reply` in the shape the Groq stub's answers had, so `act()`, cards, `Plan`/`If` and `Sequence` run unchanged. The wallet keeps the user's model settings (`~/.config/wallet/models.toml`, `0600`) and passes them in `hello`/`config`, so the child reads nothing from `$HOME`. The child runs under Landlock (the install, system dirs, a private session dir, TCP 443 and the Ollama port) and makes itself non-dumpable. The rule-based mock answers first; what it can't parse goes to the pipeline. The Groq call is removed.
- **Why:** the user chose the wallet TUI as the only front end, every pipeline UI moment moved into it, and local or remote models picked per role (P-LLM, Q-LLM) with a fallback. Reusing the Groq reply shape means the wallet's existing plan, condition and sequence code serves the real pipeline.

### D110. The wallet launches the pipeline in a Landlock sandbox; Groq is removed (`MVP02`) (2026-11-16)

- **Choice:** builds D94 and D109. `wallet/src/llm.rs` (Groq, D75) is gone; the rule-based mock answers first and everything it can't place goes to the Python pipeline child. The child is started through the wallet binary itself (`wallet --sandbox-exec --ro <p> --rw <p> --port <n> -- <python> -I -m pipeline.serve`), which drops `pe-clients`, sets `PR_SET_NO_NEW_PRIVS` and applies Landlock (ABI up to 9: filesystem, TCP connect, scopes) before `exec`, so no `unsafe` beyond `pre_exec`. Read-only: the install, `/usr`, `/lib`, `/lib64`, `/etc` (and the target of `/etc/resolv.conf`), `/proc`, `/sys/devices/system/cpu`, `/dev/urandom`, a uv-managed interpreter's prefix, the Playwright browsers and the injection model. Read-write: the session dir, `/dev/shm`, `/dev/null`. TCP connect: 443, the `local.host` port and the port of any loopback remote endpoint; a `config` that changes the ports restarts the child. `HOME` is the session dir, so a library's cache never lands in the real home. Without Landlock, dev mode warns once and runs unsandboxed; setgid mode refuses. Every pipeline process (serve, interpreter, readers) calls `prctl(PR_SET_DUMPABLE, 0)` first.
- **Reason:** the user chose the wallet TUI as the only front end, removing Groq, mock-first routing and Landlock plus a non-dumpable child (2026-11-15). A trampoline keeps the Landlock code in safe Rust in a fresh process and lets the tests run it directly. Closes I40; INADEQUACIES 45 (Groq) is fixed.

### D111. Per-user model settings, set by a first-run wizard and `model` commands (`MVP04`) (2026-11-16)

- **Choice:** the wallet keeps each user's model settings in `~/.config/wallet/models.json` (`0600`, atomic write, strict parse) and builds PIPELINE-STDIO's `config` from it; the environment (`PLLM_MODEL`, `QLLM_MODEL`, `OLLAMA_HOST` if loopback, `OPENROUTER_API_KEY`, `OPENROUTER_MODEL`) only fills the wizard's defaults. With no file, a wizard of fixed questions (no model involved) asks per role for the primary (local or remote, and the model), the fallback and `on_fail`, and for each new endpoint its name, URL and key (typed hidden); it confirms every remote role, pings every chosen model through the pipeline, then saves. Until then the pipeline is not started and the mock answers; Esc postpones it and `setup models` reopens it. `model …` changes one piece, with the same checks; `remote_ok` (the roles the user allowed to go remote) lives only in the file.
- **Reason:** the user asked for the model choice to come first in setup, without hand-editing a file, and for switching between local and remote to be seamless, confirmed on switch and shown as a badge (2026-11-15).
- **Supersedes:** `helper::default_config` (D110), the environment-only settings.

### D112. Guided onboarding with fixed questions and natural-language answers (`MVP04`) (2026-11-16)

- **Choice:** after the model wizard, on a fresh install (no policy password or no wallet) and only while the pipeline runs, the wallet walks the user through password, wallets, payees, caps, network and RPC, then shows example prompts built from `query context` names. The questions are fixed strings in code; each answer is a normal message (the mock first, then the pipeline) sent with the question as the turn's `hint`, context only, never the user's words. Whatever is planned goes through the engine's usual cards and prompts. The password step never forwards what is typed (the wallet can't set the first password, D90): it shows the command and waits for `done` or `skip`. An RPC URL is accepted only as `rpc add`, never sent to a model. Every step can be skipped; `onboard` restarts it.
- **Reason:** the user asked for setup to be guided by the wallet, answered in natural language, covering payees, caps, wallets, RPCs and starting prompts (2026-11-15). Indexers are left for later (pipeline I45).

### D113. The remaining branch plans are removed (`MVP`) (2026-11-16)

`PLAN-f03_engine_refactor.md`, `PLAN-f030201.md`, `PLAN-daemon-recurring.md` and `PLAN-policy-engine-daemon-intents-request.md` are deleted, as D58 did for the older ones. Their branches are merged, and what they decided is in D61-D65, D72-D74, D85, D86 and D102, with the current state in ARCHITECTURE. Links to them in older decisions are left as they were (this file is append-only).

### D114. Setup offers optional CUDA for the injection classifier (2026-11-17)

- **Choice:** `setup-engine-user.sh` asks whether to install CUDA-enabled PyTorch for the injection classifier. Declining selects CPU-only PyTorch. In `dev` mode it syncs the checkout's `.venv`; in `setgid` mode it installs the selected extra in `/opt/ef-pipeline`. The Anvil demo uses CPU-only PyTorch.
- **Reason:** CUDA dependencies are large and unnecessary on machines without a supported NVIDIA GPU; keep that download opt-in.
