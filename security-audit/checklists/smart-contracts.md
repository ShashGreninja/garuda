# Smart contracts (OWASP Smart Contract Top 10, plus EIP-7702 and keeper items)

Where to look (commit `1933a46f`): **`contracts/` was deleted in D131** (RecurringPayments,
RecurringDelegate, the deploy script and the keeper bot are gone). In scope:
`policy-engine/contracts/src/` (`BatchExecutor`, `BatchPayer`, `MandateExecutor`, `MandateLib`,
`RecurringPayer`, `RecurringPayment`), `policy-engine/contracts/bytecode/` (what the engine
embeds; `engine/tests/bytecode.rs`), and the engine code that calls them
(`policy-engine/engine/src/batch/`, `daemon/batch.rs`, `daemon/recurring.rs`,
`daemon/autopay.rs`). The "keeper" is now the engine's executor key for deposit-paid mandates.
Rows that named removed code stay (rows can't be deleted); answer them for the code that
replaced it, or N/A citing D131.

Tools: `slither`, `aderyn` if installed; `forge test` fuzz and invariant tests written under
`security-audit/poc/`. Use Foundry from `$HOME/.foundry/bin`.

| ID | Item | Verdict | Evidence |
|---|---|---|---|
| **SC01** | **Access control** | | |
| SC01.1 | Who can create, pause, resume, cancel or collect a mandate? Can a stranger or a payee act on another's mandate? | | |
| SC01.2 | Who can call the batch payer and the RecurringPayer; can anyone but the owner move the deposit? | | |
| SC01.3 | The executor key's powers: what can it do beyond paying due cycles? | | |
| SC01.4 | Initialization and re-initialization (front-run on deploy, init callable twice) | | |
| **SC02** | **Price oracle manipulation** | | |
| SC02.1 | Any on-chain or off-chain rate used for amounts or caps (`offchain/rates.py`, the planned QuoterV2) | | |
| **SC03** | **Logic errors** | | |
| SC03.1 | Cycle counting: paying more cycles than `count`, paying early, paying missed cycles after resume (`pay_missed`) | | |
| SC03.2 | Amount and period math: rounding, `every` of 0, `start` in the past or far future | | |
| SC03.3 | Batch modes A, B, B.1, B.2: can one payee's failure redirect or duplicate another's payment? | | |
| **SC04** | **Input validation** | | |
| SC04.1 | Zero address, the contract's own address, duplicate payees, empty lists, mismatched list lengths | | |
| **SC05** | **Reentrancy** | | |
| SC05.1 | A payee contract re-entering on receive (collect, batch pay, withdraw) | | |
| **SC06** | **Unchecked external calls** | | |
| SC06.1 | Return values of ETH transfers; a reverting payee blocking the rest | | |
| **SC07** | **Flash loans** | | |
| SC07.1 | Anything that depends on a balance read in the same transaction | | |
| **SC08** | **Integer issues** | | |
| SC08.1 | Unchecked blocks, casts to smaller types, totals of many payments | | |
| **SC09** | **Insecure randomness** | | |
| SC09.1 | Any use of block values for ids or ordering | | |
| **SC10** | **Denial of service** | | |
| SC10.1 | Unbounded loops over mandates or payees; gas griefing by a payee | | |
| **7702** | **EIP-7702 delegation** | | |
| 7702.1 | Who can call the delegate's functions on the user's EOA? Is `msg.sender == address(this)` or an equivalent enforced where needed? | | |
| 7702.2 | Storage layout of the delegate vs anything else the EOA might be delegated to (slot collisions) | | |
| 7702.3 | Revocation: does `mandate_revoke` really stop all collection, including pending cycles? | | |
| 7702.4 | Replay of an authorization across chains (chain ID 0 authorizations) or after a nonce reuse | | |
| 7702.5 | What else the delegated EOA now allows (any arbitrary call path?) | | |
| **BOT** | **Keeper and deploy** | | |
| BOT.1 | `process-due.sh` (removed, D131: N/A). Replacement: the daemon's executor runs (`daemon/autopay.rs`): inputs it trusts, executor key handling (`--private-key` must never appear), the RPC it uses, the re-send ceiling | | |
| BOT.2 | Front-running or griefing the keeper; MEV on collection | | |
| BOT.3 | Embedded bytecode in `policy-engine/contracts/bytecode/` matches the source it claims (rebuild and compare) | | |
| BOT.4 | Deploy script (removed, D131: N/A). Replacement: the engine's BatchPayer / RecurringPayer deploys: pinned networks only, no mainnet path | | |
