# Contracts: Decisions

### D1. One hub contract with a day calendar (2026-11-08)
One `RecurringPayments` contract holds every plan. Plans are filed by due day (`_calendar[day]`), not only by billing period, because custom intervals (1 to 365 days) make fixed daily/weekly/monthly groups too coarse, and a per-period group would still have to scan plans that aren't due. Processing reads only days that have arrived.

### D2. Two payment modes, chosen by the payer (2026-11-08)
`BatchPayer` (approve once, hub pulls with `transferFrom`) and `Delegated7702` (EOA delegates to `RecurringDelegate`, which pays from the payer's own balance). The payer picks at `accept` and can switch with `setMode`. Native ETH is allowed only in 7702 mode, since nothing can pull ETH with an approval.

### D3. Our keeper bot triggers processing, not Chainlink or Gelato (2026-11-08)
Batch-payer and EIP-7702 change how money moves, not when, so something still has to send a transaction. `processDue` is permissionless; our cron bot (`contracts/bot/process-due.sh`) or the policy engine calls it. A hosted automation service can be added later without contract changes.

### D4. The payee proposes, the payer accepts (2026-11-08)
The organisation (payee) sets the amount and interval. Nothing is charged until the payer accepts. Proposals are immutable, so a payee can't change terms between the payer reading and accepting them.

### D5. Whole UTC days, intervals 1 to 365 (2026-11-08)
A plan is due from 00:00 UTC of its day. Day granularity keeps the calendar simple and means every entry in a past or current day is due.

### D6. Missed periods are skipped, failed charges retried 3 times (2026-11-08)
If processing is late or a plan was paused, only one charge happens and the schedule continues on its original rhythm. A failed charge is retried daily up to 3 times, then waits for the payer to resume. Chosen so a payer is never hit by a surprise lump charge.

### D7. Single fixed ERC-20 plus ETH (2026-11-08)
The token is set at deployment. This rules out fee-on-transfer and malicious tokens, and lets the hub cap gas per call safely.

### D8. A cast front end instead of engine code (2026-11-08)
`contracts/bin/recurring` wraps every step in `cast`/`forge create`, with chain-ID checks, keystore-only signing, on-chain terms on every confirmation, and an anvil demo. It doesn't touch `policy-engine/`, so no shared file (`types.rs`, `lib.rs`, `main.rs`) changes. Wiring it into the engine is I1.

### D9. What was taken from `f020202_BatchAndSend` and what wasn't (2026-11-08)
- **Taken:** the two methods the user chooses between (a per-payer pull path and an EIP-7702 delegate); a stateless delegate with `receive()`; checking the account's code equals `0xef0100 || delegate` before relying on it; refusing to delegate over existing code; `cast send --auth <delegate>` to delegate and `--auth 0x0` to revoke; the public Sepolia RPC with a `POLICY_RPC_URL` override; UTC days; solc 0.8.30 with `evm_version = prague`.
- **Different on purpose:** f020202 has the payer sign every run behind the engine's approval screen and rejects a keeper (its INADEQUACIES #17). Here the human check is the payer's `accept`, which fixes payee, amount, token and interval on chain, and the keeper can only charge exactly that, once per period, under `maxAmount`. Payments are independent instead of all-or-nothing, so one empty wallet doesn't sink the others.
- **Not taken:** the gas break-even planner and calibration (they decide whether batching is worth it for payer-signed batches; here one `processDue` already batches every payer's due payments into one transaction), `mandates.json` (plans live on chain), and the 2300-gas stipend (payee contracts get 50k so smart wallets can receive; gas griefing is bounded by the per-call cap instead).

### D10. First test and demo run (2026-11-08)
With Foundry 1.9.0, OpenZeppelin v5.4.0 and forge-std v1.10.0 (git submodules under `contracts/lib/`): `forge fmt --check`, `forge build` and `forge test` pass (33 tests: 24 hub, 9 EIP-7702, two of them fuzz at 256 runs). `bin/demo-anvil.sh` ran end to end on anvil: both modes paid, payer C failed on day 0 and day 15 without blocking A and B, then resumed and paid; pausing A stopped A only. This closes the "not yet run" limit. The anvil delegation shortcut (`anvil_setCode` with `0xef0100 || delegate`) is honoured by anvil as a real delegation: payer B's ETH plan was paid from B's own balance. Tests read time with `vm.getBlockTimestamp()`, since `block.timestamp` can be cached across `vm.warp`.

### D11. Three `bin/recurring` fixes from the f020201 review (2026-11-09)
- **Keystore `delegate` / `revoke`:** Foundry 1.9 asks its own "Continue anyway?" before sending an EIP-7702 authorization, and without a terminal it aborts with exit 0, which the script reported as `transaction reverted:` with an empty hash. Both now pass `cast send --force`, because the script's `confirm` has already asked (and says the authorization goes to the RPC); `send` also stops with "cast send stopped before sending anything" on empty output. Tested on anvil with a throwaway keystore and no terminal: delegate and revoke both took effect, and `cast` set the self-sponsored authorization nonce correctly.
- **`HUB` exported by hand:** the deployments file is then not read, so `TOKEN` and `DELEGATE` were empty and `delegate` sent an empty authorization. `check_chain` now reads them from the hub (`token()`, `delegate()`) after checking the chain ID; `propose` and `mint` call it before using `TOKEN`. Tested on anvil with the deployments file removed: revoke, delegate, "already delegated", `propose ... token` and `mint`.
- **`accept` on a proposal whose first due day has passed:** `accept()` moves that day to today, but the confirmation showed the old date. It now shows today and says why. Tested on anvil by accepting 3 days after the proposed first day.
`bin/demo-anvil.sh` still runs end to end on anvil after the fixes, merged with `f0202_recurringpolicy`.

### D12. `RecurringDelegate` and the engine's `BatchExecutor` stay separate (2026-11-09)
- **Choice:** an account can be delegated (EIP-7702) to only one of them, and we don't merge them into one delegate. A wallet picks per feature: with `Delegated7702` hub plans it batches through the policy engine's per-payer `BatchPayer` contract; with the engine's 7702 batching it pays hub ERC-20 plans in `Allowance` mode. ETH hub plans need `Delegated7702`.
- **Why:** both tools already refuse to replace the other's delegation (`recurring delegate` needs `FORCE=1`; the engine's `batch setup` names the existing delegate and offers only its `BatchPayer` contract). Merging would put the hub's address into the shared `BatchExecutor`, whose CREATE2 address the engine embeds, and collide with `f020203_MultiSingle`'s change to `BatchExecutor`. Resolves the policy engine's I17 (its D44).

### D13. `BatchPayer` mode is renamed `Allowance`; hub charges stay outside the engine's caps (2026-11-09)
- **Choice:** `Mode.BatchPayer` is now `Mode.Allowance`, and `bin/recurring` takes `allowance` where it took `batch` (`accept`, `set-mode`). The enum value stays 1, so the ABI and existing plans don't change. Charges made by `processDue` are not counted by the policy engine's caps or ledger: recorded in INADEQUACIES, with engine integration left to I1 and I2.
- **Why:** the policy engine's `BatchPayer` is a per-payer contract that pushes a batch; ours was an approve-and-pull mode with no batching, so the same word meant two things on `f0202_recurringpolicy`. The guards on hub charges are the payer's `accept`, which fixes payee, amount, token and interval on chain, and the hub's per-token `maxAmount`. Resolves the policy engine's I18 (its D45).
- **Refines:** D2.

### D14. `PLAN-f020201_smart_cont.md` is deleted (2026-11-09)
- **Choice:** the branch plan is removed; ARCHITECTURE, DECISIONS, ISSUES and INADEQUACIES describe the contracts. It stays readable at `git show 7b490b2:docs/contracts/PLAN-f020201_smart_cont.md`.
- **Why:** the branch has landed and the plan had gone stale. Same change as the policy engine's D58.
